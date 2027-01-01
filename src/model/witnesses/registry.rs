//! `ReducerRegistry`: registration order, the recursive edge-chasing
//! query (`query_rec`), and its cycle-guard/memo state.

use crate::solver::graph::Beside;
use crate::model::file_analysis::{Acquire, DispatchTarget, FileAnalysis, SymbolFlags, SymbolTable};
use crate::model::file_analysis::ObjectOf;
use crate::model::conventions::OverloadGives;
use crate::solver::shared::NodeMark;
use super::solver::listed::{Calls, Listed};
use super::*;

mod constructed;
mod filled;
mod named_callable;
mod operand;
mod trail;
use operand::{Operand, Read};

// ---- Reducer registry ----

/// Cycle guard + result memo key for recursive bag queries, keyed by
/// `(bag_ptr, attachment, receiver_identity, arity_hint)`. Per-bag
/// entries stay separate so a legitimate cross-bag query for the same
/// attachment (the common `Member{C, m}` jump into C's own bag)
/// isn't misread as a cycle. The receiver **identity** + arity hint
/// widen the key so two queries differing only in `receiver` /
/// `arity_hint` aren't treated as duplicates — `UnionOnArgs` and
/// `Receiver` substitution can produce different answers.
///
/// The receiver slot is the receiver's FULL structural identity, not a
/// variant tag. `ReturnExpr::Receiver` substitutes the whole receiver,
/// so `ClassName("Foo")` and `ClassName("Bar")` reaching one attachment
/// resolve to different classes; a variant-only discriminant collapses
/// them to one memo key and the memo hands Foo's answer to Bar (silent
/// wrong type). A same-receiver diamond (the inheritance walk holds
/// `q.receiver` constant within one `Member` query) still hashes
/// to one key, so memoization still kills the exponential re-chase.
///
/// A `Variable` is temporal — its reducer answers AT `q.point` — so its key
/// carries the point: `$x ||= …` reads `$x` before the write the outer query
/// is resolving, which is a different question, not a cycle. Every other
/// attachment ignores the point and keeps it out of the key, so the memo
/// still collapses their diamonds.
///
/// The demand is part of it: a sub asked for its list and for one value
/// gives two answers, and a cycle through both is two unknowns. Closed as
/// one, the inner question answered the outer one's list as its value.
// TODO(cycle-close-binders): where a cycle closes depends on the binders this
// key compares (a body asked with no arity from a slot write closes above the
// slot; asked as a call it closes at it), and no read records that, so baked
// exits can differ by arity. The receiver it compares is a class's Self
// wherever the value is that class alone (`self_receiver`), so an outside
// call and a self-call close at one position. The memo's exact key meets the
// same gap from the other side: an answer's exits can depend on the order
// its questions were asked (the ADR's `cursor` probe). Rule: the closing position is a
// read of every binder the key compares. docs/adr/answer-memo.md, "What an
// answer read".
type VisitedKey = (super::BagId, WitnessAttachment, Option<String>, ArgCount, Option<ReadPoint>, (super::reducers::Part, bool), (Option<super::CallDemand>, Option<AskedFor>));

/// Which walk of a callable a question belongs to, where it is not the one its
/// name and receiver say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum AskedFor {
    /// The round call it asks (`RoundCall`).
    Call(u32),
    /// The frame at this place on the path, opened beside one of the same name
    /// that was asked with other arguments (`QueryState::path_key`).
    Beside(u32),
}

/// A remembered answer's key: the visited key, and the arguments the
/// question was asked under. The cycle guard leaves the arguments out, so a
/// callable that calls itself on ever-new argument types still meets itself,
/// and says instead which round call asks it (`RoundCall`), whose arguments
/// take in every one that comes back round.
type PathMemoKey = (VisitedKey, Option<super::reducers::CallArgsKey>);

/// Each on-path key with its position on the path (`QueryState::path_len`
/// when it entered), so a cut can say which frame it closed at.
type VisitedSet = super::QueryMap<VisitedKey, u32>;
/// What a cross-file fan-out asks the files of: a class-keyed attachment's
/// candidate files (`class_candidates_node`), or a free name's exporters
/// and linkage-visible definitions (`free_name_cross_file`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum FanOut {
    /// `of`: the file whose own package this is, where the name alone does
    /// not say which package is meant (`BagContext::whose`).
    Class { asked: WitnessAttachment, of: Option<crate::util::canonical_path::CanonicalPath> },
    Free { names: Vec<String>, ask: FreeAsk },
    /// Not files but the callables of one name in the asking bag: whether one
    /// of them may not come back (`name_may_not_complete`). Every call on the
    /// name asks it, and the answer is the name's, not the call's.
    Ends { bag: super::BagId, name: String },
}

/// A free name as a call or a read spells it: `fallback` when nothing
/// declares `name` (`Callee::Function::fallback`), `written_in` the package
/// whose `use` lines say where it is from (`Callee::Bare`).
struct FreeName<'n> {
    name: &'n str,
    fallback: Option<&'n str>,
    written_in: Option<&'n str>,
}

/// What a free name's cross-file lookup asks of the declaration it
/// reaches: the `Returns` / `Holds` split a `Member` attachment makes, for
/// a name no owner qualifies.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum FreeAsk {
    /// What calling it yields: a callable filed under the name, or a class
    /// declared under `constructs` (`Callee::Function::constructs`), whose
    /// value is an instance of itself.
    Returns { constructs: Option<String> },
    /// What the declaration of the name in this table holds: its declared
    /// place's value (`FileAnalysis::declared_place`).
    Holds(crate::model::file_analysis::NameTable),
}

impl FreeAsk {
    /// The first symbol `admits` lets through that declares `name` in `fa`
    /// for this ask. A constructed class answers for the first of a
    /// ladder's names only, and no fallback.
    fn declared_in(
        &self,
        fa: &crate::model::file_analysis::FileAnalysis,
        name: &str,
        first: bool,
        admits: impl Fn(&crate::model::file_analysis::Symbol) -> bool,
    ) -> Option<SymbolId> {
        use crate::model::file_analysis::SymKind;
        // filed under the name a reference spells it by (`linkage_identity`)
        let named = fa.filed_as(name).filter(|s| match self {
            FreeAsk::Returns { .. } => matches!(s.kind, SymKind::Sub | SymKind::Method),
            FreeAsk::Holds(table) => table.holds(s, fa.names()),
        });
        let constructed = self
            .constructs()
            .filter(|_| first)
            .into_iter()
            .flat_map(|class| fa.symbols().types_named(class).chain(fa.symbols().types_named(name).filter(move |_| class != name)))
            .filter(|s| s.kind == SymKind::Class);
        named.chain(constructed).filter(|s| admits(s)).map(|s| s.id).min()
    }

    /// The class a call constructs, whose own files are candidates too when
    /// it is filed apart from the name.
    fn constructs(&self) -> Option<&str> {
        match self {
            FreeAsk::Returns { constructs } => constructs.as_deref(),
            FreeAsk::Holds(_) => None,
        }
    }
}
/// A fan-out's identity: `VisitedKey` without the bag and the point (a
/// fan-out is point-free).
type FanOutKey = (FanOut, Option<String>, ArgCount, Option<super::CallDemand>);
/// What a fan-out's answer is remembered under: its identity, the types it
/// passes, and what of the file that asks the answer can turn on
/// (`ClassLadder::heard_by`).
type FanOutAsk = (FanOutKey, Option<super::reducers::ArgTypes>, Option<u64>);

/// Which files a class ladder asks (`class_candidates`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum CandidateHop {
    /// The files declaring the class.
    Declarers,
    /// The other files that put the ladder's callable in the class (`sub
    /// Other::f`, `*Other::f = …`, a plugin's method on a class it names).
    Installers,
    /// The files bridging the ladder's callable to the class.
    Bridging,
}

/// Is `att` a place of a class no call enters: a slot, a parameter's or an
/// alias's type?
pub(super) fn is_uncalled_place(att: &WitnessAttachment) -> bool {
    ClassLadder::of(att).is_some_and(|l| l.callable.is_none())
}

/// What the class-keyed fallback ladder (`ReducerRegistry::class_fallback`)
/// needs to know about an attachment, read off the attachment once so the
/// ladder never asks which kind it serves.
struct ClassLadder<'a> {
    /// The class whose files and ancestry the ladder walks.
    owner: &'a str,
    /// The member's spelling in the rows pre-filter
    /// (`sweep_candidate_may_answer`), with whether the rows attribute it to
    /// the class (a declared symbol) or only record it (a hash-key ref).
    /// `None`: the rows cannot prove this member's absence, so every
    /// candidate is consulted.
    rows_member: Option<(&'a str, bool)>,
    /// Is the member a callable? An arity hint selects among a callable's
    /// arms, so it rides the hops; a slot, a parameter or a type has none.
    /// A callable is also what a plugin bridge can supply.
    callable: Option<&'a str>,
    /// Does the walk enter other files (the class's candidate files, plugin
    /// bridges)? An effect question never chases another file's bag: a
    /// rehydrated copy has a new address, so the cycle guard would miss a
    /// call graph that loops back through it (`docs/adr/cfg-tier.md`
    /// §Effects). Its cross-file answers come from the index instead.
    cross_file: bool,
    /// The attachment re-keyed to a parent class; `None` when the
    /// attachment has no ancestry to walk.
    rekey: Option<fn(&WitnessAttachment, String) -> WitnessAttachment>,
    /// Whether a rung that holds the member but cannot type it ends the
    /// walk. A call dispatches to the nearest definition whatever it
    /// returns, so it does; a stored member's type is the nearest TYPED
    /// declaration's up the walk, so an untyped one only says the member
    /// exists there and the walk goes on (`ClassLadder::settles`).
    untyped_settles: bool,
    site: &'static str,
    /// The live consult's attribution tag (`mocsite.*`).
    fetch_tag: &'static str,
}

impl<'a> ClassLadder<'a> {
    /// What the answer of the files that only open the class turns on of
    /// `asker`, as one number: the programs it runs in, and whether it is
    /// sure to run with one of those that hold the member.
    fn heard_by(&self, idx: &dyn crate::model::file_analysis::CrossFileLookup, asker: &std::path::Path) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        idx.programs_of(asker).hash(&mut h);
        match self.callable {
            Some(name) => {
                let mut holding = idx.declaring_files(self.owner, name);
                holding.retain(|f| !f.loads_as(self.owner));
                for group in idx.by_program(holding) {
                    idx.always_runs_one_of(asker, &group, crate::model::file_analysis::Unseen::MayRun).hash(&mut h);
                }
            }
            // Which files hold a slot, only their text says.
            None => asker.hash(&mut h),
        }
        h.finish()
    }

    fn of(att: &'a WitnessAttachment) -> Option<ClassLadder<'a>> {
        Some(match att {
            // Which callables run in a method's place is told apart per class
            // (`ReducerRegistry::beneath`), so no class up the ladder answers.
            WitnessAttachment::Member { aspect: MemberAspect::Beneath(_), .. } => return None,
            WitnessAttachment::Member { owner, name, aspect, .. } => {
                // How a member ends is a callable's question too, and a
                // call dispatches to the nearest definition whatever it
                // states, so it walks like `Returns`.
                let callable = *aspect != MemberAspect::Holds;
                ClassLadder {
                    owner,
                    rows_member: Some((name, callable)),
                    callable: callable.then_some(name.as_str()),
                    cross_file: *aspect != MemberAspect::Effects,
                    // A parent's member is the same member one class up:
                    // same namespace, same name, same question.
                    rekey: Some(|att, p| match att {
                        WitnessAttachment::Member { space, name, aspect, .. } => {
                            WitnessAttachment::Member { owner: p, space: *space, name: name.clone(), aspect: *aspect }
                        }
                        _ => unreachable!("rekey is minted from its own attachment"),
                    }),
                    untyped_settles: callable,
                    site: match aspect {
                        MemberAspect::Returns | MemberAspect::Beneath(_) => "moc_primary",
                        MemberAspect::Holds => "field",
                        MemberAspect::Effects => "effects",
                    },
                    fetch_tag: match aspect {
                        MemberAspect::Returns | MemberAspect::Beneath(_) => "mocsite.primary",
                        MemberAspect::Holds => "mocsite.field",
                        MemberAspect::Effects => "mocsite.effects",
                    },
                }
            }
            WitnessAttachment::TypeName(name) => ClassLadder {
                owner: name,
                rows_member: None,
                callable: None,
                cross_file: true,
                // An alias names one type; the alias graph has no ancestry.
                rekey: None,
                untyped_settles: true,
                site: "type_name",
                fetch_tag: "mocsite.type_name",
            },
            _ => return None,
        })
    }

    /// The ladder of a value written at one place, which no class answers for.
    fn of_a_value() -> ClassLadder<'static> {
        ClassLadder { owner: "", rows_member: None, callable: None, cross_file: false, rekey: None, untyped_settles: true, site: "written", fetch_tag: "mocsite.written" }
    }

    /// The arity a rung is asked under: the caller's, handed down, when the
    /// ladder walks a callable; none otherwise.
    fn keep_arity<'q>(&self, q: ReducerQuery<'q>) -> ReducerQuery<'q> {
        match self.callable {
            Some(_) => q,
            None => q.uncounted(),
        }
    }

    /// Does a rung's answer end the walk? Any answer does, except an
    /// untyped or open one (`X | …` leaves part of the value to name) where
    /// the ladder walks on past it (`untyped_settles`).
    fn settles(&self, v: &ReducedValue) -> bool {
        self.untyped_settles
            || !matches!(v, ReducedValue::Type(InferredType::Unknown | InferredType::Open(_, _)))
    }
}

/// The answers a ladder's rungs give, settled in walk order: the first that
/// settles (`ClassLadder::settles`) is the walk's, and the unsettled ones are
/// the walk's answer, one beside another, should nothing settle after them.
struct RungAnswers<'q> {
    unsettled: Option<ReducedValue>,
    order: &'q dyn crate::model::file_analysis::TypeOrder,
}

impl<'q> RungAnswers<'q> {
    fn new(q: &'q ReducerQuery) -> Self {
        RungAnswers { unsettled: None, order: class_order(q) }
    }

    /// What the rung just asked answered; `Break` when the walk ends with
    /// it: the rung settled the question, or it was refused a consult
    /// (`QueryState::noting_refusal`), and what it left unsaid is not known
    /// to be nothing.
    fn offer(&mut self, ladder: &ClassLadder, state: &mut QueryState, v: ReducedValue) -> std::ops::ControlFlow<Option<ReducedValue>> {
        use std::ops::ControlFlow;
        if v != ReducedValue::None {
            if ladder.settles(&v) {
                return ControlFlow::Break(Some(beside_open(self.unsettled.as_ref(), v, self.order)));
            }
            self.unsettled = Some(beside_open(self.unsettled.as_ref(), v, self.order));
        }
        match state.open_effect().effect.refused {
            true => ControlFlow::Break(self.unsettled.take()),
            false => ControlFlow::Continue(()),
        }
    }

    fn rest(self) -> Option<ReducedValue> {
        self.unsettled
    }
}

/// `found`, the answer of a rung, beside what an earlier one left `X | …`
/// (`beside`). One the solver still holds by name may come to nothing, or to
/// no more than the earlier one said, so it can't yet stand in its place.
fn beside_open(earlier: Option<&ReducedValue>, found: ReducedValue, order: &dyn crate::model::file_analysis::TypeOrder) -> ReducedValue {
    match (earlier.and_then(ReducedValue::as_type), found.as_type()) {
        (Some(own), Some(t)) if own.is_open() => ReducedValue::Type(match super::solver::engine::may_be_unsolved(t) {
            true => crate::model::file_analysis::join(own, t, order),
            false => crate::model::file_analysis::beside(own, t, order),
        }),
        _ => found,
    }
}

/// The answers of a class's candidate files, in the order they are asked.
/// Copies of the module are rungs: the first that settles answers. The files
/// that only open the package (`Declarers::openers`) answer by group: which
/// of them the asker runs is not known, so the group's answer is the join of
/// what each says, and a group that says something hides the next. Where the
/// asker may run without any of them, that answer is open.
struct CandidateAnswers<'q> {
    rungs: RungAnswers<'q>,
    group: Option<usize>,
    said: Vec<InferredType>,
    /// The files of the group that hold the member.
    holding: Vec<std::sync::Arc<crate::model::file_analysis::CachedModule>>,
    /// Whether a framework hands the member to the class, whichever file
    /// asked it to.
    given: bool,
    /// Whether a file of the group may give the member any value.
    untold: bool,
}

impl<'q> CandidateAnswers<'q> {
    fn new(q: &'q ReducerQuery) -> Self {
        CandidateAnswers { rungs: RungAnswers::new(q), group: None, said: Vec::new(), holding: Vec::new(), given: false, untold: false }
    }

    /// The walk is at a file of `group`: `Break` when the group before it
    /// answered.
    fn enter(&mut self, ladder: &ClassLadder, q: &ReducerQuery, state: &mut QueryState, group: Option<usize>) -> std::ops::ControlFlow<Option<ReducedValue>> {
        if self.group == group {
            return std::ops::ControlFlow::Continue(());
        }
        self.group = group;
        let v = self.group_answer(ladder, q);
        self.rungs.offer(ladder, state, v)
    }

    /// What `file` answered. `defines`: whether it holds the
    /// member, read only where it answered nothing: a body nothing types may
    /// return any value, and so may one whose consult was refused.
    fn offer(
        &mut self,
        ladder: &ClassLadder,
        state: &mut QueryState,
        v: ReducedValue,
        file: &std::sync::Arc<crate::model::file_analysis::CachedModule>,
        defines: impl FnOnce() -> bool,
    ) -> std::ops::ControlFlow<Option<ReducedValue>> {
        if self.group.is_none() {
            return self.rungs.offer(ladder, state, v);
        }
        match v {
            ReducedValue::Type(t) => {
                self.said.push(t);
                self.given |= file.analysis.namespaces_bridge_to(ladder.owner);
                self.holding.push(std::sync::Arc::clone(file));
            }
            ReducedValue::None => self.untold |= state.open_effect().effect.refused || defines(),
            ReducedValue::Effects(_) => {}
        }
        std::ops::ControlFlow::Continue(())
    }

    /// The open group's answer, taken: none where no file of it types one.
    fn group_answer(&mut self, ladder: &ClassLadder, q: &ReducerQuery) -> ReducedValue {
        let mut said = std::mem::take(&mut self.said);
        let untold = std::mem::take(&mut self.untold);
        let holding = std::mem::take(&mut self.holding);
        let given = std::mem::take(&mut self.given);
        if said.is_empty() {
            return ReducedValue::None;
        }
        let sure = |ctx: &BagContext| {
            let Some((asker, idx)) = ctx.asked_in.zip(ctx.index.lookup()) else { return true };
            // A file that types a sub it doesn't declare passes on what a
            // plugin says of the class, and that holds in every run. So the
            // answer turns on the files `ClassLadder::heard_by` keys it by.
            let declaring = ladder.callable.map(|name| idx.declaring_files(ladder.owner, name));
            let declared = |f: &crate::model::file_analysis::CachedModule| declaring.as_ref().is_none_or(|d| d.iter().any(|d| d.path == f.path));
            !holding.iter().all(|f| declared(f)) || idx.always_runs_one_of(asker, &holding, crate::model::file_analysis::Unseen::MayRun)
        };
        if untold || !given && !q.context.is_none_or(sure) {
            said.push(InferredType::Unknown);
        }
        crate::model::file_analysis::join_all(&said, class_order(q)).map_or(ReducedValue::None, ReducedValue::Type)
    }

    fn rest(mut self, ladder: &ClassLadder, q: &ReducerQuery, state: &mut QueryState) -> Option<ReducedValue> {
        let v = self.group_answer(ladder, q);
        match self.rungs.offer(ladder, state, v) {
            std::ops::ControlFlow::Break(v) => v,
            std::ops::ControlFlow::Continue(()) => self.rungs.rest(),
        }
    }
}

/// A demand-guarded arm as a caller under `demand` reads it: dropped where
/// it does not run, and read by its `ScalarReads` where one value is asked.
/// A question no call states a demand for reads every arm as written; asked
/// of the callable alone, a yes or no is one (`return $x =~ /re/`), and not
/// the list it is spelled by where a list is asked.
fn open_demanded(d: &super::DemandedArm, q: &ReducerQuery) -> Option<WitnessPayload> {
    use super::{ArgCount, CallDemand, OneValueKind, ScalarReads};
    let Some(demand) = q.demand() else {
        let answers = d.reads == ScalarReads::Gives(OneValueKind::Bool) && q.arity_hint() == ArgCount::NoCall;
        return if answers { read_as_one_value(&d.arm, d.reads) } else { Some(d.arm.clone()) };
    };
    if !d.runs.admits(demand) {
        return None;
    }
    if demand != CallDemand::Scalar || matches!(d.arm, WitnessPayload::Fact { .. }) {
        return Some(d.arm.clone());
    }
    read_as_one_value(&d.arm, d.reads)
}

/// The scalar operator: `arm` read as one value by its expression's rule.
/// No witness where the rule gives a value nothing types.
fn read_as_one_value(arm: &WitnessPayload, reads: super::ScalarReads) -> Option<WitnessPayload> {
    use super::{ProjectionStep, ScalarReads};
    Some(match (arm, reads) {
        (arm, ScalarReads::Value) => arm.clone(),
        (_, ScalarReads::Count) => WitnessPayload::InferredType(BagType::of(InferredType::Numeric)),
        (_, ScalarReads::Gives(kind)) => WitnessPayload::InferredType(BagType::of(kind.ty())),
        (_, ScalarReads::Unknown) => return None,
        (_, ScalarReads::Of(s)) => WitnessPayload::Edge(WitnessAttachment::Expr(s)),
        (WitnessPayload::Edge(base), ScalarReads::Last) => {
            WitnessPayload::Projected { base: base.clone(), step: ProjectionStep::ArrayIndex(-1) }
        }
        (arm, ScalarReads::Last) => arm.clone(),
    })
}

/// The callables the effect walk met on its own path.
#[derive(Default)]
struct EndsSoFar {
    met: std::collections::HashMap<VisitedKey, super::types::Ends, super::FixedState>,
    /// The keys of `met`, in the order they were met.
    order: Vec<VisitedKey>,
    /// One of them ended in more ways than the round assumed.
    grew: bool,
    /// The open frames asking how a callable ends, outermost first.
    open: Vec<u32>,
}

impl EndsSoFar {
    /// `key` is on the path: how it ends as far as is known.
    fn met(&mut self, key: VisitedKey) -> super::types::Ends {
        if let Some(ends) = self.met.get(&key) {
            return *ends;
        }
        self.order.push(key.clone());
        self.met.insert(key, super::types::Ends::empty());
        super::types::Ends::empty()
    }

    /// Those met since `mark` are answered: their cycle has closed.
    fn close(&mut self, mark: usize) {
        for key in self.order.drain(mark..) {
            self.met.remove(&key);
        }
    }

    /// `key` answered `ends`.
    fn answered(&mut self, key: &VisitedKey, ends: super::types::Ends) {
        if let Some(known) = self.met.get_mut(key) {
            self.grew |= !known.contains(ends);
            *known |= ends;
        }
    }
}

/// Whether `att` says what a part of a variable holds.
fn is_of_part(att: &WitnessAttachment) -> bool {
    matches!(att, WitnessAttachment::Place(place) | WitnessAttachment::Join { place, .. } if !place.is_variable())
}

/// Whether `att` is a place read, or a part of one down keys and indexes: a
/// value its writes make up, which a question can take a part of.
fn drills_a_place(bag: &WitnessBag, att: &WitnessAttachment) -> bool {
    let mut read = false;
    let plain = |w: &Witness| match &w.payload {
        WitnessPayload::Edge(WitnessAttachment::Place(_)) | WitnessPayload::Projected { step: ProjectionStep::HashKey(_) | ProjectionStep::ArrayIndex(_), .. } => true,
        WitnessPayload::EvaluatedBefore(_) | WitnessPayload::EvaluatedAfter(_) => true,
        _ => false,
    };
    match att {
        WitnessAttachment::Place(_) => true,
        WitnessAttachment::Expr(_) => bag.iter_attachment(att).inspect(|_| read = true).all(plain) && read,
        _ => false,
    }
}

fn visited_key(bag: &WitnessBag, q: &ReducerQuery) -> VisitedKey {
    let b = q.keyed();
    let point = b.point.filter(|_| q.attachment.is_temporal());
    (
        bag.id(),
        q.attachment.clone(),
        receiver_key(b.receiver),
        b.arity_hint,
        point,
        (q.part().clone(), q.forcing()),
        (b.demand, b.args.round().map(AskedFor::Call)),
    )
}

/// Whether `v`, remembered for `key`, is short of what `key` asks: every right
/// side typed (`ReducerQuery::forcing`). Its frame typed them, and the system
/// it waited for put in one more since. It is asked again rather than typed
/// where it is met: a right side that comes back round to `key` has to find
/// it open.
fn owes_a_type(key: &VisitedKey, v: &ReducedValue) -> bool {
    key.5 .1 && matches!(v, ReducedValue::Type(t) if t.holds_lazy())
}

/// The position of a run's first frame: the question it was asked.
const ROOT: u32 = 1;

/// `key` of a callable, whatever it was asked for and on (`EnteredWith`): the
/// arity a call has and what it wants of the answer pick arms, and what the
/// body reads is walked the same for all (its questions are keyed by
/// neither). So two calls that differ in nothing else share the body's frames.
fn body_key(bag: &WitnessBag, q: &ReducerQuery, key: &VisitedKey) -> VisitedKey {
    let mut body = key.clone();
    named_anywhere(bag, q, &mut body);
    body.2 = None;
    body.3 = ArgCount::NoCall;
    body.6 = (None, None);
    body
}

/// `key` of a callable, whatever its arguments: a round call is asked for
/// many, and holds how they are counted itself.
fn round_key(bag: &WitnessBag, q: &ReducerQuery, key: &VisitedKey) -> VisitedKey {
    let mut round = key.clone();
    named_anywhere(bag, q, &mut round);
    round.3 = ArgCount::NoCall;
    round.6 .1 = None;
    round
}

/// `key` under the name every file knows the callable by, and in no file: the
/// asker's file and the declaring one each ask of it in a bag of their own,
/// and a call in the body that comes back round comes back to both.
fn named_anywhere(bag: &WitnessBag, q: &ReducerQuery, key: &mut VisitedKey) {
    key.1 = as_named(bag, q);
    if matches!(key.1, WitnessAttachment::Member { .. }) {
        key.0 = super::BagId::Unnamed;
    }
}

/// The callable `q` asks, under the one name every asker of it shares: a
/// call read in place asks for the sub, a call a stored row holds asks for
/// the member of its class, and both are the same body.
fn as_named(bag: &WitnessBag, q: &ReducerQuery) -> WitnessAttachment {
    let named = match q.attachment {
        WitnessAttachment::Symbol(sid) => q.context.and_then(|ctx| callable_key(ctx, *sid)).and_then(|att| named_by(bag, *sid, att)),
        _ => None,
    };
    named.unwrap_or_else(|| q.attachment.clone())
}

/// `key` holding the point `q` is asked at, for a question whose key holds
/// none (a non-temporal attachment's) asked at a point. An answer that read
/// the point is that point's, so it is filed here and found here, never
/// under the point-less key where every point would be served it.
fn at_its_point(key: &VisitedKey, q: &ReducerQuery) -> Option<VisitedKey> {
    let point = q.keyed().point.filter(|_| key.4.is_none())?;
    let mut k = key.clone();
    k.4 = Some(point);
    Some(k)
}

/// Counts what a frame on `q` reads by payload (`hop.*`), and again for an
/// `Expr` (`expr_hop.*`), whose recurring shapes are candidates for a
/// parameterised conclusion.
fn count_hops(bag: &WitnessBag, q: &ReducerQuery) {
    let live = frame_window(bag, q);
    let read: Box<dyn Iterator<Item = &Witness>> = match &live {
        Some(live) => Box::new(live.iter().copied()),
        None => Box::new(bag.iter_attachment(&q.attachment)),
    };
    let expr = matches!(q.attachment, WitnessAttachment::Expr(_));
    for w in read {
        let (hop, expr_hop) = match &w.payload {
            WitnessPayload::InferredType(_) | WitnessPayload::OverInvocant(_) => ("hop.inferred_type", "expr_hop.inferred_type"),
            WitnessPayload::Edge(_) => ("hop.edge", "expr_hop.edge"),
            WitnessPayload::Invoke { .. } => ("hop.invoke", "expr_hop.invoke"),
            WitnessPayload::ReturnExpr(_) => ("hop.return_expr", "expr_hop.return_expr"),
            WitnessPayload::Fact { .. } => ("hop.fact", "expr_hop.fact"),
            WitnessPayload::Derivation => ("hop.derivation", "expr_hop.derivation"),
            WitnessPayload::Custom { .. } => ("hop.custom", "expr_hop.custom"),
            WitnessPayload::Projected { .. } => ("hop.projected", "expr_hop.projected"),
            WitnessPayload::Blessed { .. } => ("hop.blessed", "expr_hop.blessed"),
            _ => ("hop.other", "expr_hop.other"),
        };
        crate::util::ghost_stats::count(hop);
        if expr {
            crate::util::ghost_stats::count(expr_hop);
        }
    }
}

/// How much of an answer its reader reads. A value leaving its bag leaves
/// no lazy right side behind: a `Whole` reader has every one typed; a
/// `Keys` reader has none typed and every key by name; a
/// `Top` reader keeps only what the answer's top decides (the classes it
/// dispatches on, each arm's rep, undef and absence), so the right sides a
/// container's slots hold are dropped instead of typed. Exact for that
/// projection while normalisation decides an answer's top arms from their
/// skeleton alone (`fuzz_force_top_keeps_the_top` checks it). A `Top` answer is
/// the reader's own: never stored where a `Whole` reader could read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reads<'a> {
    Whole,
    /// Which keys the value has, each at the top.
    Keys,
    /// The value past none of its keys: its answer is asked as the read of a
    /// key nothing writes, so it takes no write to a named one, and may lack
    /// any key.
    Top,
    /// The value as the writes of its whole leave it (`Part::Identity`): no
    /// write to a part of it is taken, not even one under a computed key,
    /// which `Top` takes. Such a write leaves what is there as it is, but
    /// makes a container of an undef, so an undef told here may be one.
    Kind,
    /// `Kind`, for whether a method call dies on the value
    /// (`Part::Unblessed`): it says no more of a container the code makes
    /// than that.
    Unblessed,
    /// The value as far as these keys go, outermost first: whether it is
    /// closed, whether it holds them, and what is there. It may lack any
    /// other key, and holds the top at those it has. `WriteKey::Remove` last
    /// asks what a removal would change: whether the part is there, and
    /// nothing of what it holds.
    Under(&'a [crate::model::file_analysis::WriteKey]),
}

impl Reads<'_> {
    /// The part of the value a question asked for it reads.
    pub(super) fn part(self) -> Part {
        match self {
            Reads::Whole | Reads::Keys => Part::Whole,
            Reads::Top => Part::Under([crate::model::file_analysis::WriteKey::AnyKey].into()),
            Reads::Kind => Part::Identity,
            Reads::Unblessed => Part::Unblessed,
            Reads::Under(keys) => Part::Under(keys.into()),
        }
    }
}

/// `t` with the lazy right sides it holds down `keys` typed by `force`, and
/// every other one read as the top.
fn force_under(t: InferredType, keys: &[crate::model::file_analysis::WriteKey], order: &dyn crate::model::file_analysis::TypeOrder, force: &mut dyn FnMut(&super::RightSides) -> InferredType) -> InferredType {
    use crate::model::file_analysis::WriteKey;
    fn held_at(t: &InferredType, keys: &[WriteKey], out: &mut Vec<super::RightSides>) {
        match (t, keys) {
            // Whether it is there, whatever it is.
            (_, [WriteKey::Remove]) => {}
            (InferredType::Lazy(l), _) => out.push(l.clone()),
            (InferredType::Union(arms), _) => arms.iter().for_each(|t| held_at(t, keys, out)),
            (InferredType::Open(t, _) | InferredType::Optional(t) | InferredType::Hopefully(t), _) => held_at(t, keys, out),
            (InferredType::HashWithKeys { keys: held, .. }, [WriteKey::Hash(k), below @ ..]) => {
                held.iter().filter(|(n, _)| n == k).filter_map(|(_, h)| h.as_ref()).for_each(|h| held_at(&h.open(), below, out));
            }
            (InferredType::Object { inside, .. }, _) => held_at(&inside.open(), keys, out),
            _ => {}
        }
    }
    let mut t = force_top_with(t, order, force);
    // Typing one can lay another down the same keys.
    loop {
        let mut asked = Vec::new();
        held_at(&t, keys, &mut asked);
        if asked.is_empty() {
            return drop_slot_lazies(t, order);
        }
        let typed: Vec<InferredType> = asked.iter().map(&mut *force).collect();
        let next = t.rewrite_marked(
            NodeMark::Lazy,
            order,
            &mut |n| match n {
                InferredType::Lazy(l) => asked.iter().position(|a| a == l).map(|i| typed[i].clone()),
                _ => None,
            },
            &mut |_| None,
        );
        t = next.unwrap_or(InferredType::Unknown);
    }
}

/// What the class of `object` is declared a container of, if it is one.
fn container_of<'c>(containers: &'c [crate::model::file_analysis::Container], object: &InferredType, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<&'c crate::model::file_analysis::Container> {
    let above = order.ancestry(object.class_name()?);
    containers.iter().find(|c| above.isa(&c.class))
}

/// `t` with each object its class alone, a container's with the slot that
/// says what is in it (`BagContext::containers`).
fn containers_told(t: InferredType, ctx: Option<&BagContext>) -> InferredType {
    use crate::model::file_analysis::{Held, SharedKeys};
    let order = order_in(ctx);
    let containers = ctx.map_or(&[][..], |ctx| ctx.containers);
    if containers.is_empty() {
        return t.classes_alone(order);
    }
    let contents = |object: &InferredType| {
        let InferredType::HashWithKeys { keys, rest: _, form } = object.inside()?.term() else { return None };
        let of = container_of(containers, object, order)?;
        let held = keys.held(&of.holds)?.clone()?;
        Some(Held::new(InferredType::HashWithKeys { keys: SharedKeys::new(vec![(of.holds.clone(), Some(held))]), rest: None, form: *form }))
    };
    let told = t.rewrite(order, &mut |_| None, &mut |n| {
        matches!(n, InferredType::Object { .. }).then(|| match contents(n) {
            Some(inside) => InferredType::object_with(n.bare().clone(), inside),
            None => n.bare().clone(),
        })
    });
    told.unwrap_or(t)
}

/// What a slot holds of a right side that answered `t`, typed as it is laid
/// or when a read opens the slot: the two lays give one value, or an answer
/// turns on which ran. A right side that answers nothing, or never
/// finishes, leaves a value nothing names. `Never` would take the container
/// with it (composites are strict), and a read of the container's top
/// decided what it is before any slot was typed.
pub(super) fn slot_value(t: Option<InferredType>) -> InferredType {
    t.filter(|t| !t.is_never()).unwrap_or(InferredType::Unknown)
}

/// The class order of `ctx` (`class_order`), for a reader handed no query.
fn order_in<'c>(ctx: Option<&'c BagContext>) -> &'c dyn crate::model::file_analysis::TypeOrder {
    match ctx {
        Some(ctx) => ctx,
        None => &crate::model::file_analysis::Unordered,
    }
}

/// `t` with every lazy right side typed by `force`; one that leaves a term
/// standing reads the top.
pub(super) fn force_each_with(t: InferredType, order: &dyn crate::model::file_analysis::TypeOrder, force: &mut dyn FnMut(&super::RightSides) -> InferredType) -> InferredType {
    if !t.holds_lazy() {
        return t;
    }
    let forced = t.rewrite_marked(
        NodeMark::Lazy,
        order,
        &mut |n| match n {
            InferredType::Lazy(l) => Some(force(l)),
            _ => None,
        },
        &mut |_| None,
    );
    match forced {
        Some(f) if !f.holds_lazy() => f,
        _ => InferredType::Unknown,
    }
}

/// Whether `t` is a lazy right side, through the wrappers a slot read adds.
fn lazy_at_top(t: &InferredType) -> bool {
    match t {
        InferredType::Lazy(_) => true,
        InferredType::Union(arms) => arms.iter().any(lazy_at_top),
        InferredType::Open(t, _) | InferredType::Optional(t) | InferredType::Hopefully(t) => lazy_at_top(t),
        _ => false,
    }
}

/// `t` with the lazy right sides it IS typed by `force` (a read that
/// opened a slot): those at its top, through the wrappers a slot read
/// adds, and none held inside a container.
pub(super) fn force_top_with(t: InferredType, order: &dyn crate::model::file_analysis::TypeOrder, force: &mut dyn FnMut(&super::RightSides) -> InferredType) -> InferredType {
    if !lazy_at_top(&t) {
        return t;
    }
    let forced = t.rewrite_marked(
        NodeMark::Lazy,
        order,
        &mut |n| match n {
            InferredType::Lazy(l) => Some(force(l)),
            InferredType::Union(_) | InferredType::Open(_, _) | InferredType::Optional(_) | InferredType::Hopefully(_) => None,
            // A container's slots stay lazy.
            other => Some(other.clone()),
        },
        &mut |_| None,
    );
    forced.unwrap_or(InferredType::Unknown)
}

/// `t`, whose top holds no lazy right side, with those its containers'
/// slots hold read as the top: what a `Reads::Top` reader is handed.
pub(super) fn drop_slot_lazies(t: InferredType, order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
    if !t.holds_lazy() {
        return t;
    }
    t.rewrite_marked(
        NodeMark::Lazy,
        order,
        &mut |n| match n {
            InferredType::Lazy(_) => Some(InferredType::Unknown),
            _ => None,
        },
        &mut |_| None,
    )
    .unwrap_or(InferredType::Unknown)
}

/// `(value, effect, taint)` — see `QueryState::memo`.
type MemoEntry = (std::sync::Arc<ReducedValue>, std::sync::Arc<ChaseTrace>, u32, Option<std::sync::Arc<crate::util::query_budget::CostNode>>);

/// The question a cost node answers, as one query pays for it once.
fn cost_key<T: std::hash::Hash + ?Sized>(question: &T) -> u64 {
    use std::hash::BuildHasher;
    super::FixedState::default().hash_one(question)
}

/// What an answer rests on beside its value: which binders of its question it
/// read, which open frames shaped it, and whether it was cut short. A memo
/// hit replays it (`QueryState::replay`), so an answer served from a memo
/// records what computing it would.
#[derive(Debug, Default, Clone, PartialEq)]
pub(super) struct ChaseTrace {
    /// A call chose its method by the class of an invocant no caller had
    /// supplied: the answer is one caller's, not every caller's.
    through_invocant: bool,
    /// The binders of this subtree's own question that it read.
    reads: super::Binders,
    /// The open frames above this subtree a cycle beneath it closed at
    /// ([`CutRead`]). Empty on an answer no frame above shaped.
    cuts: Vec<CutRead>,
    /// Some walk beneath it was refused a cross-file consult (the session's
    /// budget had run out), so the answer is short of what a fresh walk
    /// with budget left computes: nothing outlives the query holding it. A
    /// monotone flag, joined wherever an effect is folded in.
    refused: bool,
}

/// A cycle beneath a subtree closed at a frame above it, so the subtree's
/// answer stands on that frame's: it turns on what that frame reads of the
/// binders the two share. A
/// fresh question of the subtree's key walks that frame's question as a
/// child of its own. What the frame recorded is known when it closes
/// (`QueryState::closed`); until then the trace carries the debt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct CutRead {
    /// The frame's serial (`EffectFrame::serial`).
    frame: u32,
    /// The binders of the subtree's question that reached the question
    /// which met the frame, handed on unchanged at every hop between. A
    /// binder set afresh on the way is the same whatever the subtree was
    /// asked under, so the frame's read of it is no read of the subtree's.
    binders: super::Binders,
    assumed: Assumed,
}

/// What a subtree took from an open frame that is not that frame's own
/// answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Assumed {
    /// Nothing: it holds the frame's name, and is solved when the frame closes.
    Nothing,
    /// What a walk of the callee gives that was made for other calls too:
    /// whether it is this one's own answer is known once what they pass is
    /// solved (`QueryState::own_answers`).
    OfWalk,
    /// What the frame is assumed to be (a callable on the path has no way of
    /// ending), or gives for other arguments: it holds only while the frame is
    /// open.
    Outright,
}

/// What a frame a cycle closed at had recorded when it closed, and the
/// frames above it its own subtree was cut at.
struct ClosedFrame {
    reads: super::Binders,
    through_invocant: bool,
    cuts: Vec<CutRead>,
    refused: bool,
}

type ClosedFrames = super::QueryMap<u32, ClosedFrame>;

impl ChaseTrace {
    /// The binders this answer is a function of, among those a memo keys
    /// by: its reads, and the receiver where the answer names an invocant
    /// no caller supplied or dispatched on one (asked with a receiver, it
    /// is another answer).
    fn keyed_reads(&self) -> super::Binders {
        use super::Binders;
        let mut b = self.reads;
        if b.contains(Binders::INVOCANT) || self.through_invocant {
            b = b.union(Binders::RECEIVER);
        }
        b.intersect(KEYED_BINDERS)
    }

    fn add_cut(&mut self, c: CutRead) {
        match self.cuts.iter_mut().find(|x| x.frame == c.frame) {
            Some(x) => {
                x.binders = x.binders.union(c.binders);
                x.assumed = x.assumed.max(c.assumed);
            }
            None => self.cuts.push(c),
        }
    }

    /// Whether this answer assumed something of an open frame that holds only
    /// while the frame is open, whatever it turns out to be.
    fn assumes_outright(&self) -> bool {
        self.cuts.iter().any(|c| c.assumed == Assumed::Outright)
    }

    /// The open frames whose closing may end this answer: the innermost it
    /// assumed something of outright, and within that each it read a round
    /// call beneath. Serials count up as frames open, so the innermost
    /// frame's is the highest.
    fn ends_with(&self) -> impl Iterator<Item = (u32, Assumed)> + '_ {
        let outright = self.cuts.iter().filter(|c| c.assumed == Assumed::Outright).map(|c| c.frame).max();
        self.cuts.iter().filter(move |c| c.assumed != Assumed::Nothing && Some(c.frame) >= outright).map(|c| (c.frame, c.assumed))
    }

    /// A rough charge for what the trace holds. Every field is named, so one
    /// added later is counted or left out on purpose.
    fn heap_bytes(&self) -> usize {
        let ChaseTrace { cuts, through_invocant: _, reads: _, refused: _ } = self;
        cuts.capacity() * std::mem::size_of::<CutRead>()
    }
}

#[cfg(test)]
/// What a whole chase depends on beyond its own bag: which binders of
/// the question it read, and whether a budget cut it short.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChaseEffect {
    pub reads: super::Binders,
    pub through_invocant: bool,
    pub truncated: bool,
    /// The query's own budget ran out (`util::query_budget`): the answer is
    /// open, and is the answer under those budgets, so unlike `truncated` it
    /// is remembered and baked like any other.
    pub cut: bool,
}

/// The effect of a frame still open: what has been recorded beneath it so far.
struct EffectFrame {
    /// The question this frame asks (its address, `query_id`), and the
    /// binders it took unchanged from the one it was derived from: a read of
    /// those is a read of the enclosing frame's question too.
    query: usize,
    passed: super::Binders,
    effect: ChaseTrace,
    /// A path frame's name among the frames of its query (`CutRead::frame`);
    /// 0 for a frame that is on no path.
    serial: u32,
}

impl EffectFrame {
    fn new(query: usize, passed: super::Binders) -> Self {
        EffectFrame { query, passed, effect: ChaseTrace::default(), serial: 0 }
    }

    /// Fold in the effect of a closed child frame, or a memo hit's replay.
    fn absorb(&mut self, e: &ChaseTrace, passed: super::Binders, closed: &ClosedFrames) {
        self.effect.through_invocant |= e.through_invocant;
        self.effect.refused |= e.refused;
        self.effect.reads = self.effect.reads.union(e.reads.intersect(passed));
        for c in &e.cuts {
            self.absorb_cut(*c, passed, closed);
        }
    }

    /// Fold in a cut a subtree carries. A frame that has closed since pays
    /// the debt: what it read of the binders it shares with the subtree is
    /// read here, and the frames above it that it was cut at are owed in
    /// its place. One still open stays owed.
    fn absorb_cut(&mut self, c: CutRead, passed: super::Binders, closed: &ClosedFrames) {
        self.absorb_cut_once(c, passed, closed, &mut super::QuerySet::default());
    }

    /// A closed frame's own cuts reach the frames above it by every path
    /// through the frames between, as many paths as subsets of a chain:
    /// folding one in is idempotent, so each cut is folded
    /// once (Excel::Writer::XLSX::Chart: 38 s on paths).
    fn absorb_cut_once(&mut self, c: CutRead, passed: super::Binders, closed: &ClosedFrames, seen: &mut super::QuerySet<(u32, super::Binders, Assumed)>) {
        if !seen.insert((c.frame, c.binders, c.assumed)) {
            return;
        }
        let Some(frame) = closed.get(&c.frame) else {
            self.effect.add_cut(CutRead { binders: c.binders.intersect(passed), ..c });
            return;
        };
        self.effect.through_invocant |= frame.through_invocant;
        self.effect.refused |= frame.refused;
        self.effect.reads = self.effect.reads.union(frame.reads.intersect(c.binders).intersect(passed));
        for above in &frame.cuts {
            self.absorb_cut_once(CutRead { binders: above.binders.intersect(c.binders), ..*above }, passed, closed, seen);
        }
    }
}

fn settled_by(closed: &ClosedFrames, effect: &std::sync::Arc<ChaseTrace>) -> std::sync::Arc<ChaseTrace> {
    if effect.cuts.is_empty() {
        return std::sync::Arc::clone(effect);
    }
    let mut frame = EffectFrame::new(0, super::Binders::NONE);
    frame.effect = ChaseTrace { cuts: Vec::new(), ..(**effect).clone() };
    for c in &effect.cuts {
        frame.absorb_cut(*c, super::Binders::ALL, closed);
    }
    frame.effect.cuts.clear();
    std::sync::Arc::new(frame.effect)
}

/// A query's identity for the effect frames: its address. Two frames with
/// the same address ask the same question under the same binders.
fn query_id(q: &ReducerQuery) -> usize {
    q as *const ReducerQuery as *const () as usize
}

/// The `QueryState::low_cut` a memoized answer replays when it is reused.
/// Path positions start at 1, so both tainted marks sit at or above the root.
struct Taint;

impl Taint {
    const CLEAN: u32 = u32::MAX;
    /// Shaped by a frame above the answer's own. The per-query memo keeps
    /// which (`QueryState::memo`); every other reuse claims the shallowest
    /// one it could be: the root, whose answer is a fresh query by definition.
    const PATH: u32 = 1;
    /// The depth cap fired beneath it: no frame above is complete either.
    const TRUNCATED: u32 = 0;
}

/// What a fold-memo answer depends on beyond the per-query key and the
/// generations the memo holds: the arguments the per-query memo holds fixed
/// for one query, and whether the context reads the file's scopes. Nothing of the
/// asker is in it: a package's framework is the package's fact, read from
/// the context by owner, so one question has one entry whoever asks. A
/// bag moved or cloned keeps its name (`BagId`), so the passes over one
/// analysis share answers wherever its bag lives. The index it is asked
/// under is in it: a request asks through more than one file's scope.
type FoldMemoKey = (VisitedKey, Option<super::reducers::CallArgsKey>, bool, Option<usize>);

/// A per-query memo entry filed under the frame that shaped it.
#[derive(Clone)]
enum CutEntry {
    Memo(PathMemoKey),
    FanOut(FanOutAsk),
    SlotOwners((super::BagId, WitnessAttachment)),
}

/// What the fold memo may hold: entries die with their generation, but
/// within one a file can store an answer per attachment, and every worker
/// thread holds its own memo. Half of it is the entries stored since the
/// memo last aged, half the ones before (`FoldMemo::age`). A file whose
/// answers outgrow it walks again what it dropped, so a cap below one large
/// file's working set (Math::BigFloat's) costs more than it saves.
const FOLD_MEMO_BYTES_CAP: usize = 64 << 20;

/// The answers for one generation of the bag and of the parent graph (and,
/// for a pass over a finished analysis, of the lookup it resolves under).
/// Generations never repeat, so when either moves on every entry is dead;
/// holding only the current one keeps the memo bounded by the queries between
/// two pushes, not by the whole build.
#[derive(Default)]
struct FoldMemo {
    /// `None`: nothing asked of it yet.
    bag: Option<super::BagId>,
    epoch: u64,
    /// `None`: a build's memo, which admits any bag the build reaches but no
    /// query that can reach an index. `Some`: a pass's, which admits exactly
    /// one bag under exactly one lookup (`FoldMemoScope::for_pass`).
    owner: Option<PassOwner>,
    answers: MemoAnswers,
    /// Estimated bytes `answers` and `by_reads` hold (`fold_memo_entry_bytes`).
    bytes: usize,
    /// What `answers` and `by_reads` held when the memo last aged: still
    /// served, and an entry served from here is stored again as young.
    older: Option<Box<(MemoAnswers, ReadKeyed)>>,
    /// Every `Reduced` answer again, filed by the binders it recorded
    /// reading (`ReadKeyed`): what a miss is served from, or under a
    /// test's read audit (`read_audit::with_audit`) scored against.
    by_reads: ReadKeyed,
    /// Questions whose lane of their own answers nothing that outlives it
    /// (`on_own_lane`): a function of the question, so asked once.
    lanes_refused: super::QuerySet<u64>,
    /// What a caller keeps for the scope's life (`with_scope_held`), one
    /// per type.
    held: HeldByType,
}

type HeldByType = super::QueryMap<std::any::TypeId, Box<dyn std::any::Any>>;

/// What a cold walk of a shared answer costs (`query_budget::CostNode`), and
/// whether its query's own budget cut it. A hit charges the questions in it
/// the asker has not paid for, so whether a query is cut never turns on which
/// query filled the memo first (`docs/adr/answer-memo.md` §Query budgets).
#[derive(Clone, Debug, Default)]
pub(super) struct Paid {
    node: Option<std::sync::Arc<crate::util::query_budget::CostNode>>,
    /// A whole query's answer, cut by that query's budget: the answer to
    /// that question asked afresh as a whole query under those budgets, and
    /// to nothing else.
    cut_under: Option<crate::util::query_budget::Budgets>,
    /// The session whose spent budget refused some walk of this answer a
    /// consult (`Paid::filed`). A spent budget stays spent, so walking the
    /// question again while that session is open is refused at least as
    /// much: the answer is served there, and to no asker after it.
    short_in: Option<super::session::SessionId>,
}

impl Paid {
    pub(super) fn of(node: Option<std::sync::Arc<crate::util::query_budget::CostNode>>) -> Paid {
        Paid { node, cut_under: None, short_in: None }
    }

    /// Take the answer if the asker may: charging what is unpaid in it
    /// leaves the asker's budget standing, so a cold walk would have
    /// finished it too. One that would not is walked instead, and stops
    /// where a cold walk stops.
    pub(super) fn serve(&self) -> bool {
        if self.short_in.is_some_and(|session| super::session::refusing() != Some(session)) {
            return false;
        }
        match self.cut_under {
            // Read by its stamp, never by what the asker has left: charged
            // its walk, past the limit, as walking it on its own lane is.
            // TODO(cut-answer-order): asked from outside a cycle and read
            // from inside it, it stands where a walk in place would close the
            // cycle, so of two subs that call each other the one asked second
            // reads the first one's cut. Rule: a
            // cycle the budget cannot finish is walked once and cut as one,
            // whichever of its questions is asked (`docs/adr/answer-memo.md`).
            Some(budgets) if crate::util::query_budget::limits() == budgets => crate::util::query_budget::hit_cut(self.node.as_ref()),
            Some(_) => false,
            None => crate::util::query_budget::hit(self.node.as_ref()),
        }
    }

    /// What a walk on a lane of its own is filed under: a cut one under
    /// the limits it ran out of.
    fn of_lane(node: Option<std::sync::Arc<crate::util::query_budget::CostNode>>, cut: bool) -> Paid {
        Paid { node, cut_under: cut.then(crate::util::query_budget::limits), short_in: None }
    }

    pub(super) fn node(&self) -> Option<std::sync::Arc<crate::util::query_budget::CostNode>> {
        self.node.clone()
    }

    /// What an answer that recorded `effect` is filed with in a memo that
    /// outlives its query: as it is where every consult it asked for was
    /// made, and otherwise for the refusing session alone. `None`: that
    /// session has closed, so nobody may read it. A cut still owed names a
    /// frame not closed yet, whose refusals are not known: past the budget
    /// it may hold one, and is filed as if it did.
    fn filed(self, effect: &std::sync::Arc<ChaseTrace>) -> Option<(std::sync::Arc<ChaseTrace>, Paid)> {
        let refusing = super::session::refusing();
        if !effect.refused && (effect.cuts.is_empty() || refusing.is_none()) {
            return Some((std::sync::Arc::clone(effect), self));
        }
        let Some(session) = refusing else {
            crate::util::ghost_stats::count("memo.refused_walk");
            return None;
        };
        crate::util::ghost_stats::count("memo.short_in_session");
        let effect = match effect.refused {
            true => std::sync::Arc::clone(effect),
            false => std::sync::Arc::new(ChaseTrace { refused: true, ..(**effect).clone() }),
        };
        Some((effect, Paid { short_in: Some(session), ..self }))
    }
}

/// What one memo entry holds: an attachment's answer, a `SlotWrites`
/// bucket's writes grouped by owner (`owned_slot_writes`), or a key-owner
/// question (`KeyOwnersQuestion`).
#[derive(Clone)]
enum MemoAnswer {
    Reduced(std::sync::Arc<ReducedValue>),
    SlotOwners(std::sync::Arc<SlotOwnerIndex>),
    KeyOwners(std::sync::Arc<crate::model::file_analysis::KeyOwnersEntry>),
    WriteFold(std::sync::Arc<WriteFold>),
}

/// What an entry is filed under: a registry query, or a key-owner question,
/// which names its file by path and holds for one resolution epoch of the
/// lookup the scope pins.
#[derive(Clone, PartialEq, Eq, Hash)]
enum MemoKey {
    Fold(FoldMemoKey),
    /// By the lookup asked under too (`lookup_addr`): one file's names
    /// resolve by who asks.
    KeyOwners(crate::model::file_analysis::KeyOwnersQuestion, usize),
    /// A place's write fold as far as its last read took it: the query's
    /// own key with no read point.
    /// One of the folds a place keeps (`WRITE_FOLDS_KEPT`).
    WriteFold(WriteFoldKey, usize),
}

type MemoEntryShared = (MemoAnswer, std::sync::Arc<ChaseTrace>, Paid);

/// Each entry with the bytes it was charged when it was stored: what an
/// entry holds can grow after (a cost node keeps its reach once worked out),
/// so replacing it gives back what it was charged, not what it measures.
type MemoAnswers = super::QueryMap<MemoKey, (MemoEntryShared, usize)>;

/// The binders a memo keys an answer by.
const KEYED_BINDERS: super::Binders =
    super::Binders::RECEIVER.union(super::Binders::ARITY).union(super::Binders::ARGS).union(super::Binders::DEMAND);

/// What every answer to one question is filed under in the read audit,
/// whatever it was asked with: the bag, the attachment, the read point
/// (a temporal attachment's only), whether only identity is asked, and the
/// scope table.
type AuditBase = (super::BagId, WitnessAttachment, Option<ReadPoint>, (super::reducers::Part, bool), bool);

/// The keyed binders a question was asked under: receiver, arity, demand,
/// arguments. Blanked to the ones an answer read, it is what the audit
/// finds that answer by.
type BoundTo = (Option<String>, ArgCount, Option<super::CallDemand>, Option<super::reducers::CallArgsKey>);

fn audit_base(fk: &FoldMemoKey) -> AuditBase {
    (fk.0 .0, fk.0 .1.clone(), fk.0 .4, fk.0 .5.clone(), fk.2)
}

/// `fk`'s keyed binders, those outside `read` blanked.
fn bound_to(fk: &FoldMemoKey, read: super::Binders) -> BoundTo {
    use super::Binders;
    let keep = |b: Binders| read.contains(b);
    (
        fk.0 .2.clone().filter(|_| keep(Binders::RECEIVER)),
        if keep(Binders::ARITY) { fk.0 .3 } else { ArgCount::NoCall },
        fk.0 .6 .0.filter(|_| keep(Binders::DEMAND)),
        match &fk.1 {
            Some(args) if keep(Binders::ARG_SHAPE) => Some(args.seen_by(read)),
            _ => None,
        },
    )
}

/// The keyed binders two questions differ in.
fn binders_apart(a: &BoundTo, b: &BoundTo) -> super::Binders {
    use super::Binders;
    let args = match (&a.3, &b.3) {
        (Some(a), Some(b)) => a.apart(b),
        _ => Binders::ARGS,
    };
    [(a.0 != b.0, Binders::RECEIVER), (a.1 != b.1, Binders::ARITY), (a.2 != b.2, Binders::DEMAND), (a.3 != b.3, args)]
        .into_iter()
        .filter(|(apart, _)| *apart)
        .fold(Binders::NONE, |set, (_, b)| set.union(b))
}

// A question that misses its own key in the fold memo is answered by a
// stored answer to one that agrees with it on every keyed binder that
// answer recorded reading (`ReadKeyed`): a solve that never read its
// arguments is every call's whose arguments alone differ
// (`docs/adr/answer-memo.md` §Shared by recorded reads).

/// Binders a served answer must have been asked under, read or not. Two
/// members of one call cycle answer by whichever is solved first: the
/// first holds the cycle open, and one asked after it reads the first's
/// stored answer as a fixed value (Mojo::Server's `app` default and
/// `build_app`: `None` one way, `Unknown` the other).
/// Answers under one demand meet that order as exact hits do; sharing
/// across demands reorders it, and no read of the demand is there to
/// record, so a demand is never shared.
const SHARED_ONLY_UNDER_ONE_DEMAND: super::Binders = super::Binders::DEMAND;

/// One answer filed by its reads: its value and effect, and the question it
/// answered.
struct ReadKeyedEntry {
    value: std::sync::Arc<ReducedValue>,
    effect: std::sync::Arc<ChaseTrace>,
    asked: BoundTo,
    paid: Paid,
}

/// The fold memo again, by recorded reads: each answer filed under its
/// question's base, then under the keyed binders its effect says it read,
/// the rest blanked. If the recorded reads are true, an answer found there
/// by a question that differs only in blanked binders is that question's
/// answer too; the read audit (`read_audit`) checks exactly that.
#[derive(Default)]
struct ReadKeyed {
    answers: super::QueryMap<AuditBase, Vec<(super::Binders, super::QueryMap<BoundTo, ReadKeyedEntry>)>>,
}

impl ReadKeyed {
    /// An answer to another question that `fk`'s agrees with on every
    /// binder that answer read.
    /// `agree`: binders the answer must have been asked under too, read or
    /// not (`SHARED_ONLY_UNDER_ONE_DEMAND`).
    fn find(&self, fk: &FoldMemoKey, agree: super::Binders) -> Option<Box<ReadKeyedEntry>> {
        let asked = bound_to(fk, KEYED_BINDERS);
        self.answers.get(&audit_base(fk))?.iter().find_map(|(read, by)| {
            let hit = by
                .get(&bound_to(fk, *read))
                .filter(|hit| hit.asked != asked && binders_apart(&hit.asked, &asked).intersect(agree).is_empty())?;
            Some(Box::new(ReadKeyedEntry {
                value: std::sync::Arc::clone(&hit.value),
                effect: std::sync::Arc::clone(&hit.effect),
                asked: hit.asked.clone(),
                paid: hit.paid.clone(),
            }))
        })
    }

    /// File an answer; returns the bytes the index grew by
    /// (`read_keyed_entry_bytes`), net of an entry it replaced.
    fn insert(&mut self, fk: &FoldMemoKey, value: &std::sync::Arc<ReducedValue>, effect: &std::sync::Arc<ChaseTrace>, paid: Paid) -> isize {
        let read = effect.keyed_reads();
        let by_read = self.answers.entry(audit_base(fk)).or_default();
        let at = match by_read.iter().position(|(b, _)| *b == read) {
            Some(at) => at,
            None => {
                by_read.push((read, Default::default()));
                by_read.len() - 1
            }
        };
        let entry = ReadKeyedEntry {
            value: std::sync::Arc::clone(value),
            effect: std::sync::Arc::clone(effect),
            asked: bound_to(fk, KEYED_BINDERS),
            paid,
        };
        let charge = read_keyed_entry_bytes(fk) as isize;
        match by_read[at].1.insert(bound_to(fk, read), entry) {
            Some(_) => 0,
            None => charge,
        }
    }
}

impl FoldMemo {
    fn clear(&mut self) {
        self.answers.clear();
        self.lanes_refused.clear();
        self.bytes = 0;
        self.by_reads.answers.clear();
        self.older = None;
    }

    /// Full: what was stored since the last aging becomes the older half,
    /// and the older half before it is dropped. A memo that emptied
    /// whenever it filled threw away the answers every later query asks
    /// again (a file's hot reads), and re-solved them all.
    fn age(&mut self) {
        crate::util::ghost_stats::count("fold_memo.age");
        self.older = Some(Box::new((std::mem::take(&mut self.answers), std::mem::take(&mut self.by_reads))));
        self.bytes = 0;
    }

    fn get(&self, key: &MemoKey) -> Option<&MemoEntryShared> {
        self.answers.get(key).or_else(|| self.older.as_ref()?.0.get(key)).map(|(entry, _)| entry)
    }

    /// `get`, storing an entry found in the older half again as young.
    fn get_kept(&mut self, key: &MemoKey) -> Option<MemoEntryShared> {
        if let Some((entry, _)) = self.answers.get(key) {
            return Some(entry.clone());
        }
        let entry = self.older.as_ref()?.0.get(key)?.0.clone();
        crate::util::ghost_stats::count("fold_memo.hit_older");
        self.store(key.clone(), entry.clone());
        Some(entry)
    }

    fn find_read_keyed(&self, fk: &FoldMemoKey, agree: super::Binders) -> Option<Box<ReadKeyedEntry>> {
        self.by_reads.find(fk, agree).or_else(|| self.older.as_ref()?.1.find(fk, agree))
    }

    fn store(&mut self, key: MemoKey, entry: MemoEntryShared) {
        let charge = fold_memo_entry_bytes(&key, &entry.0, &entry.1, &entry.2);
        if self.bytes + charge > FOLD_MEMO_BYTES_CAP / 2 {
            self.age();
        }
        crate::util::ghost_stats::count("fold_memo.store");
        let freed = self.answers.insert(key, (entry, charge)).map_or(0, |(_, charged)| charged);
        self.bytes = self.bytes + charge - freed;
    }
}

/// A fold-memo probe that missed: where its answer is stored once
/// computed, and under the read audit the answer to another question that
/// the recorded reads say is this one's too.
struct FoldPending {
    stamp: FoldMemoStamp,
    fk: FoldMemoKey,
    audited: Option<Box<ReadKeyedEntry>>,
}

impl FoldPending {
    /// Score the audited answer against the one the question computed for
    /// itself. `whole`: no frame above shaped the computed one, so it is
    /// the key's own answer, as the audited one is its key's; a cut answer
    /// is one path's, and is only counted.
    #[inline(never)]
    fn audit(&self, q: &ReducerQuery, result: &ReducedValue, effect: &ChaseTrace, whole: bool) {
        let Some(found) = &self.audited else { return };
        let count = crate::util::ghost_stats::count;
        let same = *found.value == *result;
        if !whole {
            count(if same { "read_audit.cut_same" } else { "read_audit.cut_differs" });
            return;
        }
        let asked = bound_to(&self.fk, KEYED_BINDERS);
        // An answer that names an invocant, or was made from one, reads
        // the receiver only where none was supplied
        // (`settle_invocant_read`): there those marks are the asker's.
        let settled_here = match asked.0.is_none() && found.asked.0.is_some() {
            true => super::Binders::INVOCANT.union(super::Binders::RECEIVER),
            false => super::Binders::NONE,
        };
        // The reads are each an upper bound, and a memo that keeps no
        // record of them reads every binder it keys by on a hit
        // (`open_reads_since_aside`), so two sound records may differ: that
        // is counted, and is no failure of the audited one.
        let listed = |e: &ChaseTrace| {
            ChaseTrace { cuts: Vec::new(), reads: super::Binders::NONE, ..e.clone() }
        };
        let effect_same = listed(&found.effect) == listed(effect);
        if effect_same && found.effect.reads.without(settled_here) != effect.reads.without(settled_here) {
            count("read_audit.reads_differ");
        } else if effect_same && found.effect.reads != effect.reads {
            count("read_audit.same_but_invocant");
        }
        let verdict = match (same, effect_same) {
            (true, true) => "same",
            (true, false) => "effect_differs",
            (false, _) => "differs",
        };
        super::read_audit::scored(same && effect_same);
        count(&format!("read_audit.{verdict}"));
        let apart = binders_apart(&found.asked, &asked);
        for name in super::read_audit::names_of(apart) {
            count(&format!("read_audit.{verdict}.{name}"));
        }
        if same && effect_same {
            return;
        }
        let clip = |s: String| s.chars().take(700).collect::<String>();
        super::read_audit::report(format_args!(
            "read audit: {verdict} in {} for {:?} at {:?}: asked under {:?} it answers {} ({:?}); under {:?} it answered {} ({:?}), having read {}",
            super::read_audit::binder_names(apart),
            q.attachment,
            self.fk.0 .4,
            asked,
            clip(format!("{result:?}")),
            effect,
            found.asked,
            clip(format!("{:?}", found.value)),
            found.effect,
            super::read_audit::binder_names(found.effect.reads),
        ));
    }
}

/// A rough charge for one entry of the index by recorded reads: its slot,
/// and the arguments its two keys hold. The value and the effect are the
/// fold-memo entry's own, shared, and charged there; so is the base's
/// attachment, which one entry per base can stand for.
fn read_keyed_entry_bytes(fk: &FoldMemoKey) -> usize {
    const SLOT: usize = std::mem::size_of::<BoundTo>() + std::mem::size_of::<ReadKeyedEntry>() + 2 * std::mem::size_of::<usize>();
    SLOT + 2 * fk.1.as_ref().map_or(0, super::reducers::CallArgsKey::heap_bytes)
}

/// A rough charge for one fold-memo entry: the table's slot, the shared
/// value, what the effect holds and the answer's cost node. The cap bounds the
/// order of magnitude, not the byte.
fn fold_memo_entry_bytes(key: &MemoKey, answer: &MemoAnswer, effect: &ChaseTrace, paid: &Paid) -> usize {
    const SLOT: usize = std::mem::size_of::<MemoKey>() + 2 * std::mem::size_of::<usize>();
    const VALUE: usize = 128;
    let value = match answer {
        MemoAnswer::Reduced(_) => VALUE,
        MemoAnswer::SlotOwners(index) => index.by_class.values().map(|ws| VALUE * (ws.len() + 1)).sum(),
        MemoAnswer::KeyOwners(entry) => VALUE * (entry.weight() + 1),
        MemoAnswer::WriteFold(fold) => VALUE * (fold.grown.len() + 1),
    };
    fn args(key: &MemoKey) -> usize {
        match key {
            MemoKey::Fold(fk) | MemoKey::WriteFold((fk, ..), _) => fk.1.as_ref().map_or(0, super::reducers::CallArgsKey::heap_bytes),
            MemoKey::KeyOwners(..) => 0,
        }
    }
    let args = args(key);
    SLOT + value + args + effect.heap_bytes() + paid.node.as_deref().map_or(0, crate::util::query_budget::CostNode::heap_bytes)
}

/// `fold_memo_entry_bytes`, for an entry of one query's own memo.
fn path_memo_entry_bytes(key: &PathMemoKey, (_, effect, _, node): &MemoEntry) -> usize {
    const SLOT: usize = std::mem::size_of::<PathMemoKey>() + std::mem::size_of::<MemoEntry>() + 2 * std::mem::size_of::<usize>();
    const VALUE: usize = 128;
    let args = key.1.as_ref().map_or(0, super::reducers::CallArgsKey::heap_bytes);
    SLOT + VALUE + args + effect.heap_bytes() + node.as_deref().map_or(0, crate::util::query_budget::CostNode::heap_bytes)
}

/// What a pass-scoped memo may answer for: the bag the pass is over, by
/// name, so a chase that comes back to its file through another copy shares
/// what the pass has settled. The index is one per process, by address: the
/// scope borrows it for its whole life.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PassOwner {
    /// `None`: a request's scope (`FoldMemoScope::for_request`), whose
    /// readers ask several files, each through its own scope of the index.
    /// An entry's key names both, so it admits them all.
    bag: Option<super::BagId>,
    index: Option<usize>,
}

fn lookup_addr(idx: &dyn crate::model::file_analysis::CrossFileLookup) -> usize {
    idx.identity()
}

impl FoldMemo {
    fn admits(&self, bag: &WitnessBag, index: Option<&dyn crate::model::file_analysis::CrossFileLookup>) -> bool {
        match self.owner {
            None => index.is_none(),
            Some(PassOwner { bag: None, .. }) => index.is_some(),
            Some(o) => o.bag == Some(bag.id()) && o.index == index.map(lookup_addr),
        }
    }

    /// Whether the scope pins the lookup `asker`.
    fn pins(&self, asker: usize) -> bool {
        self.owner.is_some_and(|o| o.index == Some(asker))
    }

    /// Whether key-owner questions asked under the lookup `asker` may be
    /// shared here: a pass's under the one it pins, a request's under any,
    /// an entry's key naming which.
    fn admits_asker(&self, asker: usize) -> bool {
        self.pins(asker) || self.is_a_request_s()
    }

    /// A request's memo, which keeps no answer read with the index withheld.
    fn is_a_request_s(&self) -> bool {
        self.owner.is_some_and(|o| o.bag.is_none())
    }
}

thread_local! {
    /// The open build's or pass's memo, shared by every top-level query it
    /// admits while a `FoldMemoScope` is open. `None` outside both.
    static FOLD_MEMO: std::cell::RefCell<Option<FoldMemo>> = const { std::cell::RefCell::new(None) };
}

/// Shares resolved sub-answers across the top-level queries of one build, or
/// of one pass over a finished analysis.
///
/// The fold asks the same questions many times: every pass, every iteration,
/// and every call in a chain re-types the chain's prefix. Within a build the
/// answers can only change when the bag or the parent graph does, and
/// build-time queries run with no module index, so nothing outside the file
/// can move them. Any write to either moves its generation and empties the
/// memo, and only answers no frame above them shaped are stored: a subtree
/// cut short by the work budget, or by a cycle that closed above it, depends
/// on the path it was reached from.
///
/// A pass (the receiver stamp) asks one query per member access, and a flow
/// chain (`$x = $x->add()` N times) makes each one re-walk every link before
/// it: quadratic, and past the work budget the late links answer nothing.
/// Sharing settled links makes each one answered once.
pub(crate) struct FoldMemoScope<'a> {
    outer: Option<FoldMemo>,
    /// `!Send`: the scope swaps this thread's memo and must restore it here.
    _owner: std::marker::PhantomData<(&'a WitnessBag, *const ())>,
}

impl FoldMemoScope<'static> {
    /// A build's scope: its queries ask no module index.
    pub(crate) fn enter() -> Self {
        Self::open(None)
    }

    /// `enter` for one who asks a file many questions, index withheld, and
    /// may itself be asked from within a scope: that scope serves where it
    /// can keep such answers.
    pub(crate) fn enter_unless_open() -> Option<Self> {
        let open = FOLD_MEMO.with(|m| m.borrow().as_ref().is_some_and(|memo| !memo.is_a_request_s()));
        (!open).then(Self::enter)
    }
}

impl<'a> FoldMemoScope<'a> {
    /// A scope for a pass of queries on `bag` under `module_index`, both held
    /// unchanged for the scope's life. Only queries on that bag under that
    /// lookup are shared: a cross-file sub-answer folded into one of them is
    /// a value, and the memo keeps none of another bag's own.
    /// A moved `resolution_epoch` empties the memo, as it does the session's.
    pub(crate) fn for_pass(
        bag: &'a WitnessBag,
        module_index: Option<&'a dyn crate::model::file_analysis::CrossFileLookup>,
    ) -> Self {
        Self::open(Some(PassOwner {
            bag: Some(bag.id()),
            index: module_index.map(lookup_addr),
        }))
    }

    /// A scope for one request (a verb's answer, a `--batch` query) under
    /// `module_index`, held unchanged for the scope's life. A verb runs many
    /// readers over the file it was asked in, each asking what the last one
    /// asked: a question of any file, and a key-owner question, is answered
    /// once for all of them. A moved `resolution_epoch` empties it.
    pub(crate) fn for_request(module_index: &'a dyn crate::model::file_analysis::CrossFileLookup) -> Self {
        Self::open(Some(PassOwner { bag: None, index: Some(lookup_addr(module_index)) }))
    }

    fn open(owner: Option<PassOwner>) -> Self {
        let fresh = Some(FoldMemo { owner, ..FoldMemo::default() });
        let outer = FOLD_MEMO.with(|m| std::mem::replace(&mut *m.borrow_mut(), fresh));
        // The value stores the scope holds keep atoms that name lazy right
        // sides, so a term keeps one number for as long as they live.
        super::lazy::spelling_opens();
        FoldMemoScope { outer, _owner: std::marker::PhantomData }
    }
}

thread_local! {
    /// What `with_scope_held` keeps for the top-level query being answered
    /// where no `FoldMemoScope` is open. `None` outside every query.
    static QUERY_HELD: std::cell::RefCell<Option<HeldByType>> = const { std::cell::RefCell::new(None) };
}

/// One top-level query's own `QUERY_HELD`; the asking query's, if any, comes
/// back when it drops.
struct QueryHeld {
    outer: Option<HeldByType>,
}

impl QueryHeld {
    fn open() -> Self {
        QueryHeld { outer: QUERY_HELD.with(|h| h.borrow_mut().replace(HeldByType::default())) }
    }
}

impl Drop for QueryHeld {
    fn drop(&mut self) {
        QUERY_HELD.with(|h| *h.borrow_mut() = self.outer.take());
    }
}

/// `f` on the `T` the open scope keeps for its life, made on first use; with
/// no scope open, on the one the top-level query keeps for its own, and
/// outside every query on a `T` of its own. The memo epoch resets the scope,
/// so what is kept never outlives the index it was made against.
pub(crate) fn with_scope_held<T: Default + 'static, R>(f: impl FnOnce(&mut T) -> R) -> R {
    fn held<X>(x: impl FnOnce(Option<&mut HeldByType>) -> X) -> X {
        FOLD_MEMO.with(|m| match m.borrow_mut().as_mut() {
            Some(memo) => x(Some(&mut memo.held)),
            None => QUERY_HELD.with(|q| x(q.borrow_mut().as_mut())),
        })
    }
    let id = std::any::TypeId::of::<T>();
    // Out of its keeper while `f` runs: a question it asks may open a scope.
    let Some(taken) = held(|h| h.map(|h| h.remove(&id))) else {
        crate::util::ghost_stats::count("scope_held.unscoped");
        return f(&mut T::default());
    };
    let mut kept: Box<T> = taken.and_then(|b| b.downcast().ok()).unwrap_or_default();
    let r = f(&mut kept);
    held(|h| h.map(|h| h.insert(id, kept)));
    r
}

/// The witnesses a frame of `q` reads of its own attachment when that is
/// fewer than all of them: a temporal read at a point takes the window live
/// there (`WitnessBag::live_at`), whatever the variable's other writes. A
/// hop is charged what it reads, so a read past N writes costs the window,
/// not N.
fn frame_window<'b>(bag: &'b WitnessBag, q: &ReducerQuery) -> Option<Vec<&'b Witness>> {
    let point = q.keyed().point?;
    q.attachment.is_temporal().then(|| bag.live_at(q.attachment, point)).flatten()
}

impl Drop for FoldMemoScope<'_> {
    fn drop(&mut self) {
        let outer = self.outer.take();
        FOLD_MEMO.with(|m| *m.borrow_mut() = outer);
        super::lazy::spelling_closes();
    }
}

/// Answer `q` from the fold memo, or hand back the generations and key to
/// store under once it is computed (`None` when no scope is open, or when the answer may depend
/// on more than this file: a query that can reach the module index is never
/// shared).
///
/// Out of line and boxed for the same reason as `note_moc_exit`: `query_rec`
/// is live hundreds of frames deep, and the key's temporaries would grow every
/// one of them.
#[inline(never)]
fn fold_memo_probe(
    bag: &WitnessBag,
    q: &ReducerQuery,
    key: &VisitedKey,
    state: &mut QueryState,
) -> Result<std::sync::Arc<ReducedValue>, Option<Box<FoldPending>>> {
    let Some(stamp) = fold_memo_stamp(bag, q) else {
        return Err(None);
    };
    let fk = fold_memo_key(key.clone(), q);
    let pointed = at_its_point(key, q);
    let pointed_fk = pointed.clone().map(|k| fold_memo_key(k, q));
    let mut hit = with_current_memo(&stamp, |memo| memo.get_kept(&MemoKey::Fold(fk.clone()))).flatten();
    let mut found_at = key.clone();
    if hit.is_none() {
        if let (Some(pfk), Some(p)) = (pointed_fk.as_ref(), pointed.as_ref()) {
            hit = with_current_memo(&stamp, |memo| memo.get_kept(&MemoKey::Fold(pfk.clone()))).flatten();
            found_at = p.clone();
        }
    }
    if hit.is_some() && state.on_path(key) {
        crate::util::ghost_stats::count("fold_memo.hit_on_path");
        return Err(None);
    }
    let hit = hit.filter(|(answer, _, paid)| matches!(answer, MemoAnswer::Reduced(_)) && paid.serve());
    let Some((MemoAnswer::Reduced(cached), effect, paid)) = hit else {
        // The audit is the check of this lookup: under it the found answer
        // is scored against a fresh solve instead of served.
        if !super::read_audit::enabled() && !state.on_path(key) {
            let found = with_current_memo(&stamp, |memo| memo.find_read_keyed(&fk, SHARED_ONLY_UNDER_ONE_DEMAND)).flatten();
            let (found, found_at) = match (found, pointed_fk.as_ref(), pointed.as_ref()) {
                (Some(found), ..) => (Some(found), key.clone()),
                (None, Some(pfk), Some(p)) => (with_current_memo(&stamp, |memo| memo.find_read_keyed(pfk, SHARED_ONLY_UNDER_ONE_DEMAND)).flatten(), p.clone()),
                (None, ..) => (None, key.clone()),
            };
            if let Some(found) = found.filter(|found| found.paid.serve()) {
                crate::util::ghost_stats::count("fold_memo.read_keyed_hit");
                if crate::util::ghost_stats::enabled() {
                    let apart = binders_apart(&found.asked, &bound_to(&fk, KEYED_BINDERS));
                    crate::util::ghost_stats::count(&format!("fold_memo.read_keyed_hit.{}", super::read_audit::binder_names(apart)));
                }
                state.replay_hit(Some(q), &found.effect, Taint::CLEAN);
                state.memo.insert((found_at, q.keyed().args_key()), (std::sync::Arc::clone(&found.value), std::sync::Arc::clone(&found.effect), Taint::CLEAN, found.paid.node()));
                return Ok(std::sync::Arc::clone(&found.value));
            }
        }
        let audited = super::read_audit::enabled()
            .then(|| with_current_memo(&stamp, |memo| memo.find_read_keyed(&fk, SHARED_ONLY_UNDER_ONE_DEMAND)).flatten())
            .flatten();
        return Err(Some(Box::new(FoldPending { stamp, fk, audited })));
    };
    crate::util::ghost_stats::count("fold_memo.hit");
    state.replay_hit(Some(q), &effect, Taint::CLEAN);
    state.memo.insert((found_at, q.keyed().args_key()), (std::sync::Arc::clone(&cached), effect, Taint::CLEAN, paid.node()));
    Ok(cached)
}

/// Whether `q` is answered already, in this query's memo or the fold memo,
/// so asking it is one hit and walks nothing. A look only: nothing is
/// charged or replayed, and an entry the asker could not take reads as held
/// all the same (the ask then walks, which is the order this only guides).
fn answer_held(bag: &WitnessBag, q: &ReducerQuery, state: &QueryState) -> bool {
    let key = visited_key(bag, q);
    if state.on_path(&key) {
        return false;
    }
    let keys: Vec<VisitedKey> = std::iter::once(key.clone()).chain(at_its_point(&key, q)).collect();
    if keys.iter().any(|k| state.remembered(&(k.clone(), q.keyed().args_key())).is_some()) {
        return true;
    }
    let Some(stamp) = fold_memo_stamp(bag, q) else { return false };
    keys.into_iter().any(|key| {
        let fk = fold_memo_key(key, q);
        with_current_memo(&stamp, |memo| memo.get(&MemoKey::Fold(fk)).is_some_and(|e| matches!(e.0, MemoAnswer::Reduced(_)))).unwrap_or(false)
    })
}

thread_local! {
    /// The places whose call chains `read_call_chain_earliest_first` is
    /// reading on this thread.
    static CALL_CHAIN_READING: std::cell::RefCell<Vec<crate::model::file_analysis::Place>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// One place's chain being read; leaves the set however the read ends.
struct ChainReading;

impl ChainReading {
    fn enter(place: &crate::model::file_analysis::Place) -> Self {
        CALL_CHAIN_READING.with(|c| c.borrow_mut().push(place.clone()));
        ChainReading
    }
}

impl Drop for ChainReading {
    fn drop(&mut self) {
        CALL_CHAIN_READING.with(|c| c.borrow_mut().pop());
    }
}

/// The generations a query on `bag` answers under, when an open memo may
/// share it (`None` when no scope is open, or when the answer may depend on
/// more than the scope pins).
fn fold_memo_stamp(bag: &WitnessBag, q: &ReducerQuery) -> Option<FoldMemoStamp> {
    let index = q.context.and_then(|ctx| ctx.index.answering());
    if bounds_unfilled()
        // A run that holds its exits answers with questions where another
        // answers nothing, so it shares with none (its own memo is `EdgeMemo`).
        || q.context.is_some_and(|ctx| ctx.index.holds_exits())
    {
        return None;
    }
    let epoch = index.map(|idx| idx.resolution_epoch());
    match bag.id() {
        super::BagId::Unnamed => None,
        // What a stored row answers is read through the index alone: the
        // key names the row's file and content, and there is no bag
        // to move.
        super::BagId::Row(_) => index
            .filter(|idx| FOLD_MEMO.with(|m| m.borrow().as_ref().is_some_and(|memo| memo.pins(lookup_addr(*idx)))))
            .map(|_| FoldMemoStamp { bag: None, epoch }),
        // A request's memo holds answers of many bags, each under its key.
        id => {
            let holds_one_bag = FOLD_MEMO.with(|m| m.borrow().as_ref().filter(|memo| memo.admits(bag, index)).map(|memo| !memo.is_a_request_s()))?;
            Some(FoldMemoStamp {
                bag: holds_one_bag.then_some(id),
                epoch,
            })
        }
    }
}

fn fold_memo_key(key: VisitedKey, q: &ReducerQuery) -> FoldMemoKey {
    let scoped = q.context.is_some_and(|ctx| !ctx.scopes.is_empty());
    (key, q.keyed().args_key(), scoped, asked_under(q))
}

/// Which index, or which file's scope of it, `q` is asked under. A run that
/// holds its exits hands what it kept to the next run, asked through a
/// handle of its own, and reads one index all the same.
fn asked_under(q: &ReducerQuery) -> Option<usize> {
    q.context.filter(|ctx| !ctx.index.holds_exits()).and_then(|ctx| ctx.index.answering()).map(lookup_addr)
}

/// Run `f` on the open memo, first emptying it if `stamp` names generations
/// it does not hold: they never repeat, so every entry it has is dead. An
/// epoch only grows, so a walk the index moved under holds a stamp older than
/// the memo's: nothing there is its own (`None`), and what the memo holds is
/// newer than the walk, not dead.
fn with_current_memo<T>(stamp: &FoldMemoStamp, f: impl FnOnce(&mut FoldMemo) -> T) -> Option<T> {
    FOLD_MEMO.with(|m| {
        let mut m = m.borrow_mut();
        let memo = m.as_mut()?;
        let same_bag = stamp.bag.is_none_or(|b| memo.bag == Some(b));
        if same_bag && stamp.epoch.is_some_and(|e| e < memo.epoch) {
            crate::util::ghost_stats::count("fold_memo.stale_asker");
            return None;
        }
        if !stamp.matches(memo) {
            memo.clear();
            if stamp.bag.is_some() {
                memo.bag = stamp.bag;
            }
            if let Some(epoch) = stamp.epoch {
                memo.epoch = epoch;
            }
        }
        Some(f(memo))
    })
}

/// The generations a probe saw. A query without a context reads no parent
/// graph, so it leaves the memo's parent generation alone; one without an
/// index reads no other file, so it leaves the epoch alone; a key-owner
/// question reads no bag of the scope's, so it leaves the generation alone.
#[derive(Clone, Copy)]
struct FoldMemoStamp {
    bag: Option<super::BagId>,
    epoch: Option<u64>,
}

impl FoldMemoStamp {
    fn matches(&self, memo: &FoldMemo) -> bool {
        self.bag.is_none_or(|b| memo.bag == Some(b))
            && self.epoch.map_or(true, |e| e == memo.epoch)
    }
}

#[inline(never)]
fn fold_memo_store(
    fk: Box<FoldPending>,
    result: &std::sync::Arc<ReducedValue>,
    effect: &std::sync::Arc<ChaseTrace>,
    paid: Paid,
) {
    let Some((effect, paid)) = paid.filed(effect) else { return };
    let FoldPending { stamp, fk, .. } = *fk;
    {
        // Charged to the memo's bytes, which the cap check in
        // `fold_memo_insert` reads next: the index holds as many entries as
        // the memo, and clearing the memo clears it.
        FOLD_MEMO.with(|m| {
            if let Some(memo) = m.borrow_mut().as_mut().filter(|memo| stamp.matches(memo)) {
                let grew = memo.by_reads.insert(&fk, result, &effect, paid.clone());
                memo.bytes = memo.bytes.saturating_add_signed(grew);
            }
        });
    }
    fold_memo_insert(&stamp, MemoKey::Fold(fk), MemoAnswer::Reduced(std::sync::Arc::clone(result)), &effect, paid);
}

fn fold_memo_insert(stamp: &FoldMemoStamp, fk: MemoKey, answer: MemoAnswer, effect: &std::sync::Arc<ChaseTrace>, paid: Paid) {
    let Some((effect, paid)) = paid.filed(effect) else { return };
    FOLD_MEMO.with(|m| {
        if let Some(memo) = m.borrow_mut().as_mut().filter(|memo| stamp.matches(memo)) {
            memo.store(fk, (answer, effect, paid));
        }
    });
}

/// A place's write fold (`lower_extensions`) as far as its latest read took
/// it: the deltas it laid, the witnesses a read at their sites could see,
/// and the fold's state after the last of them. Witnesses are named by
/// place in the bag the stamp names. A later read whose
/// deltas begin with these, over the same witnesses up to the last one's
/// site, continues from here: what laying a delta reads stands at and
/// before its own site, so the reads that follow lay only their own.
struct WriteFold {
    laid: Listed,
    /// Every witness reaching some site up to the last laid delta's: the
    /// zero-width ones and those starting no later than it.
    seen: Listed,
    /// The shapes grown so far, by the delta each stands at.
    grown: Vec<(usize, InferredType)>,
    current: Option<InferredType>,
    last_effective: Option<usize>,
    prev: Option<Point>,
    run: Option<HeldRun>,
    /// How many of the writes, from the first, were laid without the uses
    /// that hold at the read: those before its last reset.
    bare: usize,
}

/// Calls in a row that may each write parts of a place
/// (`$o->a($_[0], $_[1])->b($_[0], $_[1])`), over what stood before the
/// first. A part then holds the value where any of its calls writes, which
/// is one arm naming the calls and not an arm for each: every read of a
/// chain of N calls would otherwise join as many as came before it. Only
/// writes whose order says nothing of what the place holds are in one run.
#[derive(Clone)]
struct HeldRun {
    under: InferredType,
    parts: Vec<HeldPart>,
}

/// One value the calls `on` may each write to one part of a place.
#[derive(Clone)]
struct HeldPart {
    hops: Vec<crate::model::file_analysis::WriteKey>,
    how: Lands,
    value: Option<InferredType>,
    on: Calls,
}

impl HeldRun {
    /// Whether a write of `value` at `hops` leaves the same whichever of the
    /// run's calls it comes before: it shares no part with them, or all of
    /// them write anything at all.
    fn takes(&self, hops: &[crate::model::file_analysis::WriteKey], value: &Option<InferredType>) -> bool {
        let anything = |v: &Option<InferredType>| matches!(v, None | Some(InferredType::Unknown));
        self.parts.iter().all(|p| crate::model::file_analysis::WriteKey::apart(&p.hops, hops) || anything(&p.value) && anything(value))
    }
}

impl WriteFold {
    /// Every value it holds.
    fn values(&self) -> impl Iterator<Item = &InferredType> {
        let run = self.run.iter().flat_map(|r| std::iter::once(&r.under).chain(r.parts.iter().filter_map(|p| p.value.as_ref())));
        self.grown.iter().map(|(_, t)| t).chain(&self.current).chain(run)
    }
}

/// A `WriteFold` a read takes up, its witnesses named by this read's indices.
struct ResumedWriteFold {
    fold: std::sync::Arc<WriteFold>,
    effect: std::sync::Arc<ChaseTrace>,
    grown: Vec<(usize, InferredType)>,
    last_effective: Option<usize>,
}

/// The witnesses of `raw` a read at a site up to `last` can see, by their
/// places in the bag. A write is none of them: laying reads it only as a
/// delta (`splice_grown` drops it from every base), and those are compared
/// as `laid`.
fn write_fold_seen(raw: &[&Witness], places: &[Option<usize>], last: Point) -> Listed {
    raw.iter()
        .zip(places)
        .filter(|(w, _)| !matches!(w.payload, WitnessPayload::Extend(_)) && (w.span.start == w.span.end || w.span.start <= last))
        .filter_map(|(_, at)| *at)
        .collect()
}

/// A place's write folds by the place read, what the values under its writes
/// are asked for where that is not what the writes are read as, and the uses
/// its writes' bases are met with.
type WriteFoldKey = (FoldMemoKey, Vec<Part>, Vec<Use>);

/// Who keeps a read's write fold: the open memo, or, where a run that holds
/// its exits shares with no other (`fold_memo_stamp`), the run itself.
#[derive(Clone)]
enum FoldHome {
    Memo(FoldMemoStamp),
    Run,
}

/// Where `q`'s place keeps its write folds, when anything may.
///
/// A part only escapes name reads the writes as any part no write names does
/// (`WitnessBag::part_laid`): the escapes are opened after. So reads of such
/// parts share a fold where what stands under the writes is asked for the
/// same. Only a value read off another place, or a body that runs later, may
/// be asked for the part itself.
fn write_fold_key(bag: &WitnessBag, q: &ReducerQuery, uses: &[Use], raw: &[&Witness]) -> Option<(FoldHome, WriteFoldKey)> {
    let laid = bag.part_laid(q.attachment, q.part());
    // `None`: something under the writes is asked for the part itself.
    let under = || {
        if laid == *q.part() || bag.may_be(q.attachment).next().is_some() {
            return None;
        }
        let mut under: Vec<Part> = Vec::new();
        for w in raw {
            match &w.payload {
                WitnessPayload::Edge(on) => {
                    let asked = |part: &Part| bag.part_met(on, &bag.part_named(on, part), None);
                    let part = asked(q.part());
                    if part != asked(&laid) && !under.contains(&part) {
                        under.push(part);
                    }
                }
                WitnessPayload::Projected { step, .. } if Part::key(step).is_some() => return None,
                _ => {}
            }
        }
        Some(under)
    };
    // A value the call passed is kept under its place in what was passed,
    // which is the same however many a later read finds shifted off.
    let passed = bag.passed_at(q.attachment, q.part(), q.point()).and_then(|at| i32::try_from(at).ok());
    let (part, under) = match (passed, under()) {
        (Some(at), _) => (Part::Under([crate::model::file_analysis::WriteKey::Index(at)].into()), Vec::new()),
        (None, Some(under)) => (laid.clone(), under),
        (None, None) => (q.part().clone(), Vec::new()),
    };
    let filed = q.derive(q.attachment).for_part(part);
    let q = &filed;
    let home = match q.context.is_some_and(|ctx| ctx.index.holds_exits()) {
        true => FoldHome::Run,
        false => FoldHome::Memo(fold_memo_stamp(bag, q)?),
    };
    let mut key = visited_key(bag, q);
    key.4 = None;
    Some((home, (fold_memo_key(key, q), under, uses.to_vec())))
}

/// The slot a place keeps the fold of its first `n` writes in. Reads come in
/// any order (a statement reads its right side before the place it stores in,
/// a chain is asked from its last call back), so a place keeps the last few
/// folds and, for every power of two, the last one that many writes long times
/// an odd number: each shorter read finds one close under it, and N reads lay
/// about N log N writes in the worst order.
fn write_fold_slot(n: usize) -> usize {
    match n.trailing_zeros() as usize {
        ones if ones < WRITE_FOLD_LOW => n % (1 << WRITE_FOLD_LOW),
        level => (1 << WRITE_FOLD_LOW) + level,
    }
}

/// Folds of every length are kept for the last `1 << WRITE_FOLD_LOW` writes.
const WRITE_FOLD_LOW: usize = 3;

/// The slots that may hold a fold of at most `n` writes.
fn write_fold_slots(n: usize) -> impl Iterator<Item = usize> {
    let levels = WRITE_FOLD_LOW..n.checked_ilog2().map_or(0, |l| l as usize + 1);
    (1..(1 << WRITE_FOLD_LOW).min(n + 1)).chain(levels.map(|l| (1 << WRITE_FOLD_LOW) + l))
}

/// The lengths past `from` a read laying `to` writes keeps a fold at on its
/// way: the last of each power of two, the greatest first.
fn write_fold_marks(from: usize, to: usize) -> Vec<usize> {
    let mut marks: Vec<usize> = (WRITE_FOLD_LOW..to.checked_ilog2().map_or(0, |l| l as usize + 1))
        .filter_map(|l| {
            let last = to >> l;
            Some((last - (1 - last % 2)) << l).filter(|&n| from < n && n < to)
        })
        .collect();
    marks.sort_unstable_by_key(|&n| std::cmp::Reverse(n));
    marks
}

/// A kept write fold, with what laying it recorded and cost.
type KeptWriteFold = (std::sync::Arc<WriteFold>, std::sync::Arc<ChaseTrace>, Paid);

/// The write folds a run keeps for itself, by place and slot.
type RunFolds = super::QueryMap<(WriteFoldKey, usize), KeptWriteFold>;

/// The folds `kept` finds by slot that laid the first writes of `laid`, the
/// longest first.
fn longest_first(laid: &[usize], kept: impl FnMut(usize) -> Option<KeptWriteFold>) -> Vec<KeptWriteFold> {
    let mut kept: Vec<_> = write_fold_slots(laid.len()).filter_map(kept).filter(|(fold, ..)| fold.laid.len <= laid.len()).collect();
    kept.sort_by_key(|(fold, ..)| fold.laid.len);
    let mut on = Listed::default();
    kept.retain(|(fold, ..)| {
        laid[on.len..fold.laid.len].iter().for_each(|&at| on.push(at));
        on == fold.laid
    });
    kept.reverse();
    kept
}

/// Whether `v` says a stored member holds nothing any write left there: no
/// write's object turned out to be its owner's, or none ever came back with
/// a value. That is a member nobody wrote, however its cycle was entered
/// (Lean: `Gate.shut_is_unwritten`).
fn never_written(q: &ReducerQuery, v: &ReducedValue) -> bool {
    matches!(q.attachment, WitnessAttachment::Member { aspect: crate::model::witnesses::MemberAspect::Holds, .. })
        && matches!(v, ReducedValue::Type(InferredType::Never))
}

/// A `SlotWrites` bucket's writes by the class of the object each writes.
struct SlotOwnerIndex {
    by_class: super::QueryMap<String, Vec<SortedWrite>>,
    /// Writes whose object the solver still holds by name, each with that
    /// object: whose slot it writes is settled where the object is.
    unsettled: Vec<(InferredType, Witness)>,
}

/// A slot's write, and whether the object it writes is the one its method is
/// called on (`$self->{me} = $self`): the object the slot is read on is then
/// that method's own object, and otherwise says nothing of it.
struct SortedWrite {
    write: Witness,
    on_own: bool,
}

/// The classes of the objects a write may land on, each once, and whether one
/// of its objects is the writer's own (`SortedWrite::on_own`). Filed once more
/// for its other object, the write is solved twice at every read of the slot,
/// and again for each such write what it holds goes through.
fn one_entry_a_class(mut objects: Vec<(&str, bool)>) -> Vec<(&str, bool)> {
    objects.sort_unstable_by_key(|&(class, on_own)| (class, !on_own));
    objects.dedup_by_key(|&mut (class, _)| class);
    objects
}

/// A sorted bucket that holds while the frame it was cut at is open: what its walk
/// recorded and the shallowest frame it was cut at, both replayed by a hit.
#[derive(Clone)]
struct PathSlotOwners {
    index: std::sync::Arc<SlotOwnerIndex>,
    effect: std::sync::Arc<ChaseTrace>,
    low: u32,
    node: Option<std::sync::Arc<crate::util::query_budget::CostNode>>,
}

/// `written` where `object`, a value still being solved, is one of `class`.
fn written_on(object: InferredType, class: &str, written: InferredType) -> InferredType {
    super::solver::engine::mint_aux(object, super::solver::engine::AuxOp::When { holds: super::Holds::Object(class.to_string()), value: written })
}

/// Whether a value of type `t` may be an object of `class`.
fn may_be(t: &InferredType, class: &str) -> bool {
    t.class_names().any(|c| c == class)
}

/// The key the bucket's index is kept under: a root question of the bucket
/// itself, asked with no receiver and no arguments, since what a write's
/// object is does not depend on which owner asks. `None` where no memo may
/// hold it.
fn slot_owners_key(bag: &WitnessBag, q: &ReducerQuery, bucket: &WitnessAttachment) -> Option<(FoldMemoStamp, FoldMemoKey)> {
    let stamp = fold_memo_stamp(bag, q)?;
    let bucket_q = ReducerQuery::new(bucket, q.context);
    Some((stamp, fold_memo_key((bag.id(), bucket.clone(), None, ArgCount::NoCall, None, Default::default(), (None, None)), &bucket_q)))
}

/// `walk`, the question `key` cut in what its asker had left, asked again on
/// a lane of its own (`query_budget::own_lane`): its answer and what it is
/// filed under, so every asker reads one answer whichever asked first.
/// `None` where the lane's answer is no function of the question: it holds
/// something the lane minted (`stands` is false), a property of the question
/// remembered for the memo's generation, or the lane entered a question open
/// above it, where a walk in place closes a cycle the lane does not
/// (`query_budget::lanes`), a property of where it is asked. While that
/// question is open no other lane is started: each would end there too.
fn on_own_lane<R>(stamp: &FoldMemoStamp, key: u64, walk: impl FnOnce() -> R, stands: impl FnOnce(&R) -> bool) -> Option<(R, Paid)> {
    if with_current_memo(stamp, |memo| memo.lanes_refused.contains(&key)).unwrap_or(true) {
        crate::util::ghost_stats::count("budget.own_lane.refused_before");
        return None;
    }
    if crate::util::query_budget::lane_would_end() {
        crate::util::ghost_stats::count("budget.own_lane.doomed");
        return None;
    }
    crate::util::ghost_stats::count("budget.own_lane");
    let lane = crate::util::query_budget::own_lane(key, walk);
    if lane.ended {
        return None;
    }
    if !stands(&lane.value) {
        crate::util::ghost_stats::count("budget.own_lane.scoped");
        with_current_memo(stamp, |memo| memo.lanes_refused.insert(key));
        return None;
    }
    if lane.cut {
        crate::util::ghost_stats::count("budget.own_lane.cut");
    }
    Some((lane.value, Paid::of_lane(lane.node, lane.cut)))
}

/// Where the answers of one key-owner solve are filed, and the epoch it was
/// asked at.
pub(crate) struct KeyOwnersFiling {
    stamp: FoldMemoStamp,
    asker: usize,
    /// The solve's cost: every answer it settles is filed under it, so an
    /// asker served any of them pays for the solve once.
    frame: crate::util::query_budget::CostFrame,
}

/// Begin a solve under `idx`: `None` when no memo that may hold it is open.
pub(crate) fn key_owners_filing(idx: &dyn crate::model::file_analysis::CrossFileLookup) -> Option<KeyOwnersFiling> {
    let asker = lookup_addr(idx);
    let admits = FOLD_MEMO.with(|m| m.borrow().as_ref().is_some_and(|memo| memo.admits_asker(asker)));
    let stamp = admits.then(|| FoldMemoStamp { bag: None, epoch: Some(idx.resolution_epoch()) })?;
    with_current_memo(&stamp, |_| ())?;
    Some(KeyOwnersFiling { stamp, asker, frame: crate::util::query_budget::open_frame() })
}

impl KeyOwnersFiling {
    /// The answer an earlier solve of this epoch settled for `question`.
    pub(crate) fn settled(&self, question: &crate::model::file_analysis::KeyOwnersQuestion) -> Option<std::sync::Arc<crate::model::file_analysis::KeyOwnersEntry>> {
        let key = MemoKey::KeyOwners(question.clone(), self.asker);
        FOLD_MEMO.with(|m| match m.borrow_mut().as_mut().filter(|memo| self.stamp.matches(memo))?.get(&key) {
            Some((MemoAnswer::KeyOwners(entry), _, paid)) if paid.serve() => Some(std::sync::Arc::clone(entry)),
            _ => None,
        })
    }
}

/// File what a solve settled, unless the index moved while it ran: an answer
/// read across a mutation is no epoch's.
pub(crate) fn key_owners_remember(
    idx: &dyn crate::model::file_analysis::CrossFileLookup,
    filing: KeyOwnersFiling,
    answers: impl Iterator<Item = (crate::model::file_analysis::KeyOwnersQuestion, crate::model::file_analysis::KeyOwnersEntry)>,
) {
    // A spent budget stopped the solve short of its fixed point, or a type
    // it read: what it reached is no answer.
    if filing.stamp.epoch != Some(idx.resolution_epoch()) || crate::util::query_budget::spent().is_some() {
        return;
    }
    let mut answers = answers.map(|(q, entry)| (MemoKey::KeyOwners(q, filing.asker), entry)).peekable();
    let Some((first, _)) = answers.peek() else { return };
    // The question records no effect to say whether a consult beneath it was
    // refused, so past the session's budget it is filed as if one was.
    let no_effect = std::sync::Arc::new(ChaseTrace { refused: super::session::refusing().is_some(), ..ChaseTrace::default() });
    let paid = Paid::of(filing.frame.close(cost_key(first), crate::util::query_budget::Walk::Whole));
    for (key, entry) in answers {
        fold_memo_insert(&filing.stamp, key, MemoAnswer::KeyOwners(std::sync::Arc::new(entry)), &no_effect, paid.clone());
    }
}

/// A frame's computed subtree (`QueryState::frame`).
struct Framed<T> {
    value: T,
    /// Which frame it was (`EffectFrame::serial`).
    serial: u32,
    effect: std::sync::Arc<ChaseTrace>,
    /// The taint the answer carries (`QueryState::leave_frame`).
    taint: u32,
    /// The outermost frame a cut beneath it closed at.
    cut: u32,
    /// A pass beneath it ended short of its fixed point
    /// (`QueryState::short`).
    short: bool,
}

/// An answer cut at a frame above it, as computed: shared once that frame
/// has solved its recursion (`QueryState::promote_solved`).
struct SolvedInside {
    paid: Paid,
    fold_key: Box<FoldPending>,
    value: std::sync::Arc<ReducedValue>,
    effect: std::sync::Arc<ChaseTrace>,
    /// An answer that held a name of the system being solved: its value is
    /// the path memo's entry under this key once the solve settles it
    /// (`settle_holders`), which `promote_solved` reads.
    held: Option<PathMemoKey>,
    /// The mark its frame opened at and the one it was filed at: what was
    /// filed between is what it was made of (`KeptInside::take_with`).
    since: usize,
    at: usize,
    /// Its frame closed set aside, and a read above went on from it.
    kept: bool,
}

/// Answers whose frame was set aside for a system above it, until something
/// above reads them. Only what is read there is one of that system's answers
/// a later question may be served (`promote_solved`); the rest go with the
/// query.
struct KeptInside<K, T> {
    /// By the mark each was filed at.
    filed: std::collections::BTreeMap<usize, KeptAnswer<K, T>>,
    by_key: std::collections::HashMap<K, usize>,
}

struct KeptAnswer<K, T> {
    key: K,
    /// The mark its frame opened at.
    since: usize,
    of: T,
}

impl<K, T> Default for KeptInside<K, T> {
    fn default() -> Self {
        KeptInside { filed: Default::default(), by_key: Default::default() }
    }
}

impl<K: Clone + Eq + std::hash::Hash, T> KeptInside<K, T> {
    /// Keep `of`, filed at `at` by a frame that opened at `since`.
    fn keep(&mut self, key: K, since: usize, at: usize, of: T) {
        self.by_key.insert(key.clone(), at);
        self.filed.insert(at, KeptAnswer { key, since, of });
    }

    fn holds(&self, key: &K) -> bool {
        self.by_key.contains_key(key)
    }

    /// The answer under `key` is another now, filed by its own frame.
    fn forget(&mut self, key: &K) {
        if let Some(at) = self.by_key.remove(key) {
            self.filed.remove(&at);
        }
    }

    /// The answer under `key`, after everything still kept that was filed
    /// while its frame was open: what asking it again would file.
    fn take_with(&mut self, key: &K) -> Vec<T> {
        let Some(at) = self.by_key.get(key).copied() else { return Vec::new() };
        let Some(since) = self.filed.get(&at).map(|s| s.since) else { return Vec::new() };
        let made_of: Vec<usize> = self.filed.range(since..=at).map(|(at, _)| *at).collect();
        let taken: Vec<KeptAnswer<K, T>> = made_of.iter().filter_map(|at| self.filed.remove(at)).collect();
        taken
            .into_iter()
            .map(|kept| {
                self.by_key.remove(&kept.key);
                kept.of
            })
            .collect()
    }
}

/// What waits for the frame it was cut at, filed by that cut, so a frame that
/// closes takes its own and passes over none that waits for one further out:
/// beneath a loop every frame closes with all of the loop's answers so far
/// still waiting.
struct FiledByCut<T> {
    /// By cut, each with when it was filed, in that order.
    by_cut: std::collections::BTreeMap<u32, Vec<(usize, T)>>,
    filed: usize,
}

impl<T> Default for FiledByCut<T> {
    fn default() -> Self {
        FiledByCut { by_cut: Default::default(), filed: 0 }
    }
}

impl<T> FiledByCut<T> {
    /// What is filed from here on is filed since this mark.
    fn mark(&self) -> usize {
        self.filed
    }

    fn file(&mut self, cut: u32, of: T) {
        self.by_cut.entry(cut).or_default().push((self.filed, of));
        self.filed += 1;
    }

    /// Take out those filed since `mark` and cut at `pos` or deeper, in the
    /// order they were filed.
    fn take_closed(&mut self, pos: u32, mark: usize) -> Vec<T> {
        let mut taken: Vec<(usize, T)> = Vec::new();
        for at_cut in self.by_cut.range_mut(pos..).map(|(_, v)| v) {
            let from = at_cut.partition_point(|(filed, _)| *filed < mark);
            taken.extend(at_cut.drain(from..));
        }
        while self.by_cut.last_entry().is_some_and(|e| *e.key() >= pos && e.get().is_empty()) {
            self.by_cut.pop_last();
        }
        taken.sort_unstable_by_key(|(filed, _)| *filed);
        taken.into_iter().map(|(_, of)| of).collect()
    }

    fn forget_since(&mut self, mark: usize) {
        self.by_cut.retain(|_, at_cut| {
            at_cut.truncate(at_cut.partition_point(|(filed, _)| *filed < mark));
            !at_cut.is_empty()
        });
    }
}

/// What an `expr_ends` walk is asked. `Ends` may leave unresolved a
/// method no known callable of fails to come back from: the top keeps the
/// arm that answer would. `ArgWrites` resolves every call, since whether
/// the callee writes `@_` is what the top would lose.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum EndsAsk {
    Ends,
    ArgWrites,
}

/// One step of `expr_ends`'s walk. `OnlyCycle` is an expression whose every
/// witness edged back onto the walk: the bottom inside the cycle, and the top
/// where the walk started, since an empty answer reads as "never completes".
enum EndsWalk {
    Ends(Ends),
    OnlyCycle,
    Top,
}

/// A held call's answers so far, by the receiver each is dispatched on.
type SendCases = std::collections::BTreeMap<super::solver::engine::Receiver, Option<InferredType>>;

/// Per-top-level-`query` traversal state: the cycle guard plus a result
/// memo. The bag forms a DAG of edges; without memoization a diamond
/// (two paths reaching one shared sub-attachment) re-chases the shared
/// subtree on every path, which is exponential on dense files
/// (SQL::Abstract's method graph took minutes). The memo caches each
/// attachment's resolved value *for the duration of one top-level query*
/// so a re-reached node returns in O(1).
///
/// Soundness vs the cycle guard: `query_rec` only consults/stores the
/// memo for a key that is NOT currently on the path (the visited-guard
/// has already returned for on-path keys). A cached value is therefore
/// the node's resolution computed with that node off the path — exactly
/// what any other off-path reentry would compute. The memo is dropped
/// when the top-level query returns, so it never leaks state across
/// queries whose context (scopes / module_index) differs.
pub(super) struct QueryState {
    /// The index state the query began under; `None` when it asks no index.
    began: Option<super::session::AsOf>,
    rounds: Rounds,
    /// The query's frames and aux unknowns in the solver's tables. Dropped
    /// after `rounds`, which forgets the unknowns of its own nothing read.
    solver_scope: super::solver::engine::Scope,
    /// A system read the top in place of what its equations say
    /// (`group_at_top`): the answer says less than the bag does.
    gave_up: bool,
    /// The query's work and byte meters, or a share of the enclosing
    /// query's (`util::query_budget`).
    budget: crate::util::query_budget::QueryGuard,
    /// This state opened the meter: its answer is the query's, open where
    /// the budget stopped it.
    meter_root: bool,
    /// Its first frame is the whole question (`for_query`), so that frame's
    /// answer, cut by the query's own budget, is the query's answer. Off once
    /// it is answered: what is forced after it is no whole question.
    whole_query: bool,
    visited: VisitedSet,
    /// The cross-file fan-outs on the current path, and the answers of those
    /// already walked this query (`fan_out_node`). The bag-free twins of
    /// `visited` and `memo`.
    /// Each with the round call it is asked for, as `VisitedKey` holds it.
    fan_outs: super::QueryMap<(FanOutKey, Option<u32>), u32>,
    /// The arguments the fan-out at each path position was asked with, and
    /// whether it was met again under others: its name is then not the
    /// question it answers (`own_answer`).
    fan_out_args: super::QueryMap<u32, (Option<super::reducers::ArgTypes>, bool)>,
    fan_out_memo: super::QueryMap<FanOutAsk, (std::sync::Arc<ReducedValue>, std::sync::Arc<ChaseTrace>, u32)>,
    /// The buckets sorted by owner while an object of theirs was still being
    /// solved (`slot_owners`), by bag and bucket: what each says holds as
    /// long as the frame it was cut at is open, as `memo`'s path answers do.
    slot_indices: super::QueryMap<(super::BagId, WitnessAttachment), PathSlotOwners>,
    /// The bag the query was asked of. An open document's is no file the
    /// index can hand back, so none of its lazy right sides may be met in
    /// another file's chase (`force_crossing`).
    asked_bag: Option<super::BagId>,
    /// The file of each bag a lazy right side was laid in, one copy a bag.
    lazy_files: super::QueryMap<super::BagId, Option<std::sync::Arc<std::path::Path>>>,
    // `Arc` so a memo store/hit clones one heap pointer, not the
    // (String-bearing) `ReducedValue`. `HashMap::new()` pre-allocates
    // no buckets, so a shallow query that never re-reaches a node (the
    // common hover/completion 1–2-hop case) pays nothing for the memo —
    // the table is lazily allocated on the first insert.
    /// The effect beside each value is what computing the subtree recorded.
    /// A memo hit skips the subtree, so the entry carries it and the hit
    /// replays it.
    ///
    /// The taint is the `low_cut` a hit replays: `CLEAN` for a value no
    /// frame above it shaped, which is what a fresh query of the key
    /// computes; for one a frame above shaped, that frame's path position,
    /// re-filed when the frame closes (`refile_cut_at`). A hit then cuts the
    /// reader where a fresh walk would have, so the frames above the one it
    /// depends on stay whole.
    memo: super::QueryMap<PathMemoKey, MemoEntry>,
    /// Where `memo` holds each answer, by what the answer read of the
    /// question (`file_by_reads`). A name of an entry dropped since finds
    /// nothing.
    memo_by_reads: super::QueryMap<AuditBase, Vec<(super::Binders, super::QueryMap<BoundTo, PathMemoKey>)>>,
    /// The calls dispatched to fill their cases, whichever fill did it.
    dispatches: Dispatches,
    /// The questions and calls open now, for whoever asks why a file is slow.
    trail: trail::Trail,
    /// What earlier runs over the same bag answered (`EdgeMemo`), each entry
    /// clean and good in this run as it stands.
    earlier: super::QueryMap<PathMemoKey, MemoEntry>,
    /// The same answers by what each read of how it was asked, for a
    /// question put under other binders (every sub that reads one variable
    /// reads it under its own arguments).
    earlier_by_reads: ReadKeyed,
    /// How far this run and the earlier ones laid each place's writes, for a
    /// run no memo shares (`FoldHome::Run`).
    write_folds: RunFolds,
    /// Those of the earlier runs, each good in this one as it stands: apart,
    /// so a run looks again at its own alone when it ends.
    earlier_write_folds: RunFolds,
    /// The memo and fan-out entries a frame on the path shaped, by its
    /// position: re-filed when it closes.
    cut_at: super::QueryMap<u32, Vec<CutEntry>>,
    /// Frames on the current path: the next frame's position. Starts at
    /// `ROOT`, and 0 lies above every frame.
    path_len: u32,
    /// The shallowest path position a cut has closed at since the innermost
    /// open frame entered (`CLEAN` when none). A frame whose subtree's mark is
    /// at or below its own position closed every cycle itself.
    low_cut: u32,
    /// What the open frames' answers rest on so far (`ChaseTrace`): one per
    /// open `query_rec` frame, the query's own at the bottom.
    effects: Vec<EffectFrame>,
    /// The path positions of the `Join` frames open on it. A cut closing at
    /// one is a loop's recurrence on itself (`docs/adr/cfg-tier.md` §Loops).
    open_joins: Vec<u32>,
    /// How many of them are loop heads.
    open_heads: u32,
    /// The sets of right sides being typed, by where their terms stand
    /// (`right_sides`).
    sides_open: super::QueryMap<(super::BagId, u128), super::RightSides>,
    /// Frames a cycle closed at after running through a join opened above
    /// them: a read inside a loop that the loop's recurrence runs through.
    recurs_at: super::QuerySet<u32>,
    /// The name a frame's value is held by beneath it, by its path
    /// position: what its own cycle answers.
    frame_names: super::QueryMap<u32, u32>,
    /// The serial of the last frame that gave up its name to a system still
    /// to be solved (`unname_frame`).
    set_aside: Option<u32>,
    /// What each open frame of a callable was entered with, by its path
    /// position.
    entered_with: super::QueryMap<u32, EnteredWith>,
    /// The round calls asked, each by the first of its unknowns, and those
    /// whose frame is open, by the question: its name and round call.
    round_named: super::QueryMap<u32, usize>,
    rounds_open: super::QueryMap<VisitedKey, Vec<(u32, usize)>>,
    /// The frames of each callable's body on the path (`body_key`), outermost
    /// first, a round call's left out.
    bodies_open: super::QueryMap<VisitedKey, Vec<u32>>,
    /// The callables whose walk came back to a frame that stayed open above
    /// it (`body_key`): that frame, by its path position and serial. A call of
    /// one is a call of the recursion though its body is not on the path.
    came_back: super::QueryMap<VisitedKey, (u32, u32)>,
    /// The frame each closed frame of a callable came back to, by its serial.
    closed_into: super::QueryMap<u32, (u32, u32)>,
    /// The open frames asked for no call: what is asked beneath one is asked
    /// as if nothing were open above it.
    asked_afresh: Vec<u32>,
    /// What each open frame asked for a call was passed.
    asked_with: super::QueryMap<u32, super::reducers::ArgTypes>,
    /// The open frames beside each question of their name (`path_key`).
    beside: super::QueryMap<VisitedKey, Vec<u32>>,
    /// The round calls each question on the path has had, by the names of
    /// their answers.
    rounds_met: super::QueryMap<VisitedKey, Vec<RoundMet>>,
    /// The round calls each callee and receiver has among the calls the
    /// solver dispatches: the call that asked it, whose value is its answer.
    rounds_sent: super::QueryMap<RoundSent, Vec<(u32, usize)>>,
    /// The answers given to each open frame's own questions, innermost
    /// last: what its answer holds that was charged beneath it
    /// (`answer_bytes`). Held, not addressed, so no list they name is freed
    /// and its address reused before the frame is charged.
    beneath: Vec<Vec<std::sync::Arc<ReducedValue>>>,
    /// What each frame name a system solved is the value of, where known:
    /// a recursion the solver closes is named by it (`solve_frame`).
    unknown_names: super::QueryMap<u32, crate::model::file_analysis::DefName>,
    /// Each shared container forced in this query and what it forced to
    /// (`force_all`), the input held so its address names it: a value two
    /// reads hand over (one callable's answer at two call sites) forces to
    /// one value, shared as the eager answer is.
    forced: super::QueryMap<usize, (InferredType, InferredType)>,
    /// How many passes this query has named (`name_pass`).
    passes_named: u32,
    /// Remembered answers that hold a pass by name, by the pass, as indices
    /// into `holder_table`: when it closes, each hold becomes the pass's
    /// value (`close_pass`).
    holders: super::QueryMap<u32, Vec<u32>>,
    /// The value of each name closed so far (a frame's, or an unknown a
    /// system solved or topped), written where the name closes
    /// (`QueryState::names_closed`): a value still in hand that names one, or
    /// a value here that named a frame open when it was solved, reads it
    /// there, whichever frame asked.
    settled: super::QueryMap<u32, Option<InferredType>>,
    /// What each call held back was asked for on each receiver, in order.
    asked_for: super::QueryMap<(u32, super::solver::engine::Receiver), Vec<by_value::Question>>,
    /// The entry of each question a call was asked (`ask_method`).
    entries: super::QueryMap<Asking, Entry>,
    /// Each remembered answer that has held a pass, once, so a pass's list
    /// is a list of small ids that dedup without hashing a key.
    holder_table: Vec<Holder>,
    /// What each holder's answer is the value of (`RecName`), by its id:
    /// what a recursion its pass closes into is written by.
    holder_names: Vec<Option<crate::model::file_analysis::DefName>>,
    holder_ids: super::QueryMap<Holder, u32>,
    /// `Holder::Candidate`'s answers, by index; `None` once remembered.
    unsettled_candidates: Vec<Option<UnsettledCandidate>>,
    /// Remembered answers made on an assumption about a frame on the path,
    /// with that frame's serial (`ChaseTrace::ends_with`, `forget_assumed`).
    assumed: Vec<AssumedBy>,
    /// The walks read beneath each frame that were cut at it, by its serial,
    /// and once it has closed whether what they gave is each reader's own
    /// answer.
    read_of_walks: super::QueryMap<u32, WalksRead>,
    /// How each callable the effect walk met on its own path ends, as far as
    /// the rounds so far say (`ends_rounds`).
    ends_so_far: EndsSoFar,
    /// Answers cut at a frame still open above them, with the outermost
    /// frame they were cut at and their fold-memo key: once that frame has
    /// solved its recursion, each is what a fresh query of its key computes,
    /// and the fold memo may share it (`promote_solved`).
    solved_inside: FiledByCut<SolvedInside>,
    /// Those of them that hold a name of a frame set aside, until a frame
    /// above reads them.
    kept_inside: KeptInside<PathMemoKey, SolvedInside>,
    /// The names a system the solver solved has closed to a value (a
    /// frame's own, its aux unknowns, a set-aside system's): an answer that
    /// held only these settled to their least fixed point. A name closed
    /// otherwise (a group given up as the top, a loop's passes, a lone
    /// recursion's μ) is not in it, nor is one closed to nothing: a fresh
    /// question reads the arm it stands for as untyped.
    solver_closed: std::collections::HashSet<u32, crate::model::witnesses::FixedState>,
    /// Where each open frame's records in `solved_inside` begin, by
    /// position: a pass round its recurrence forgets the records of the
    /// pass before (`forget_solved_since`).
    solved_marks: super::QueryMap<u32, usize>,
    /// A pass round a recurrence ended short of its fixed point beneath the
    /// frame being answered (a pass limit, a pass refused for depth, an arm
    /// left untyped): its answer is what this path reached, which a fresh
    /// question of its key, with fewer passes open, may pass. Carried up
    /// like the cut mark and replayed by a memo hit (`short_keys`).
    short: bool,
    /// The remembered answers computed short.
    short_keys: super::QuerySet<PathMemoKey>,
    /// The expressions `expr_ends` is inside, by bag. Its own cycle guard:
    /// the effect walk follows edges `query_rec` never frames, and a span
    /// that several nodes collapse onto (a macro expansion) edges to itself.
    /// Keyed by the open path frame too: past a frame, `query_rec` cuts.
    ends_path: super::QuerySet<(u32, super::BagId, WitnessAttachment)>,
    /// The frames on the path, by position: each one's serial.
    path_frames: Vec<u32>,
    /// The classes whose own object a frame on the path runs on, each with
    /// the outermost such frame's position (`may_name_invocant`).
    path_selves: Vec<(u32, String)>,
    /// The serial the next path frame takes; never reused within a query.
    next_serial: u32,
    /// The open frames a cycle has closed at.
    cut_frames: super::QuerySet<u32>,
    /// Those of them that have closed since, with what each had read: what
    /// an answer cut at one owes (`EffectFrame::absorb_cut`).
    closed: ClosedFrames,
}

/// A remembered answer, by the table that remembers it.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Holder {
    Answer(PathMemoKey),
    FanOut(FanOutAsk),
    Candidate(usize),
}

/// The reads of an open question set aside for a while
/// (`QueryState::set_open_reads_aside`): the marks on the query, and those
/// already settled on its frame.
#[derive(Default)]
struct OpenReads {
    marked: super::Binders,
    settled: super::Binders,
}

/// A candidate file's answer that named an open pass when it was made. The
/// tiers that outlive the query (the session memo, a sweep's verdicts)
/// take it once it names none: a name means nothing outside its query.
struct UnsettledCandidate {
    path: std::path::PathBuf,
    key: super::ConsultVerdictKey,
    value: std::sync::Arc<ReducedValue>,
    /// The binders the key holds: the passes it waits on may yet read any.
    keyed: super::Binders,
    effect: Option<std::sync::Arc<ChaseTrace>>,
    paid: Paid,
}

/// Read each closed name of `passes` as its value in every equation still
/// set aside (`engine::close_live`).
fn close_live(passes: &[(u32, Option<InferredType>)], order: &dyn crate::model::file_analysis::TypeOrder) {
    super::solver::engine::close_live(passes, &|terms| {
        let naming = crate::model::file_analysis::Naming { answer: None, holders: vec![None; terms.len()] };
        // A term that reads as nothing once the names close is the least value.
        crate::model::file_analysis::close_passes(passes, terms, &naming, order).into_iter().map(|t| t.unwrap_or_else(least)).collect()
    });
}

/// The solver's least value: what an equation set aside reads where a name
/// it holds answered nothing.
fn least() -> InferredType {
    InferredType::Never
}

/// The frame `name`, whose body is `t`, set aside for a later system (that
/// of the round call `under`, for one asked beneath it): it answers its own
/// name until that one is solved. One that waits on nothing in the query has
/// no such system, and is closed here once, so no read of it closes it again.
fn set_aside(name: u32, t: &InferredType, under: Option<u32>) -> ReducedValue {
    use super::solver::engine as eng;
    eng::defer_frame(name, t.clone());
    match under {
        Some(frame) => eng::waits_for(name, frame),
        None => {
            eng::stand(name, t);
        }
    }
    ReducedValue::Type(InferredType::pending(name))
}

/// What a frame closes its name over.
enum FrameBody {
    Value(InferredType),
    /// Nothing but its own name: the least value.
    Least,
    /// The frame answered nothing, which says nothing about its value: what
    /// holds the name reads the top, as the equations holding it do
    /// (`solve_frame_untyped`).
    Untold,
}

impl FrameBody {
    fn of(v: &ReducedValue, name: u32) -> FrameBody {
        match v {
            ReducedValue::Type(t) => t.without_pass(name).map_or(FrameBody::Least, FrameBody::Value),
            ReducedValue::Effects(_) | ReducedValue::None => FrameBody::Untold,
        }
    }
}

/// What closing a pass reads beside the values: the order its joins are
/// made under, and the index whose tiers take a candidate's settled answer.
struct Closing<'a> {
    order: &'a dyn crate::model::file_analysis::TypeOrder,
    index: Option<&'a dyn crate::model::file_analysis::CrossFileLookup>,
}

impl<'a> Closing<'a> {
    fn of(q: &'a ReducerQuery) -> Closing<'a> {
        Closing { order: super::reducers::class_order(q), index: q.context.and_then(|ctx| ctx.index.answering()) }
    }
}

fn recursion_name(bag: &WitnessBag, q: &ReducerQuery) -> Option<crate::model::file_analysis::DefName> {
    // A member one sub answers, this file's or another's, is that sub's return.
    if let WitnessAttachment::Member { owner, name, aspect: MemberAspect::Returns, .. } = q.attachment {
        let mut subs = subs_named(bag, q.attachment);
        if let (Some(sub), None) = (subs.next(), subs.next()) {
            return named_in(bag, q, &WitnessAttachment::Symbol(sub));
        }
        let declaring = q.context.and_then(|ctx| ctx.index.answering()).map(|idx| (idx, idx.declaring_files(owner, name)));
        if let Some((idx, [file])) = declaring.as_ref().map(|(idx, files)| (idx, files.as_slice())) {
            let declares = idx.symbols_present(file);
            let mut subs = declares.symbols().callables_in(name, Some(owner));
            if let (Some(sub), None) = (subs.next(), subs.next()) {
                return WitnessAttachment::Symbol(sub.id).recursion_name(None, declares.symbols(), Some(&file.path));
            }
        }
    }
    named_in(bag, q, q.attachment)
}

/// `WitnessAttachment::recursion_name` of `of`, in the file `q` is asked in.
fn named_in(bag: &WitnessBag, q: &ReducerQuery, of: &WitnessAttachment) -> Option<crate::model::file_analysis::DefName> {
    match q.context {
        Some(ctx) => of.recursion_name(Some(bag), ctx.symbols, ctx.file),
        None => of.recursion_name(None, SymbolTable::empty(), None),
    }
}

/// What a frame opened for `q` is the value of: `recursion_name`, and for
/// a call's own value its callee's return. A recursion entered with other
/// arguments than its body passes (`f(3)` reaching `f()`) closes at the
/// inner call's frame, and that μ is the callee's return all the same.
fn frame_name(bag: &WitnessBag, q: &ReducerQuery) -> Option<crate::model::file_analysis::DefName> {
    use crate::model::file_analysis::{DefName, RecName};
    recursion_name(bag, q).or_else(|| {
        let WitnessAttachment::Expr(_) = q.attachment else { return None };
        bag.iter_attachment(q.attachment).find_map(|w| match &w.payload {
            WitnessPayload::Invoke { callee: Callee::Function { local: Some(sid), .. }, .. } => {
                let callee = WitnessAttachment::Symbol(*sid);
                match q.context {
                    Some(ctx) => callee.recursion_name(Some(bag), ctx.symbols, ctx.file),
                    None => callee.recursion_name(None, SymbolTable::empty(), None),
                }
            }
            WitnessPayload::Invoke { callee: Callee::Function { name, local: None, .. } | Callee::Bare { name, .. } | Callee::Method { name, .. }, .. } => {
                Some(DefName::new(RecName::Returns(name.clone()), None))
            }
            _ => None,
        })
    })
}

/// What a fan-out that answers a return is the return of. A fan-out spans
/// files, so it names no one declaration.
fn fan_out_name(key: &FanOutKey) -> Option<crate::model::file_analysis::DefName> {
    use crate::model::file_analysis::{DefName, RecName};
    match &key.0 {
        FanOut::Class { asked, .. } => asked.recursion_name(None, SymbolTable::empty(), None),
        FanOut::Free { names, ask: FreeAsk::Returns { constructs: None } } => {
            names.first().map(|n| DefName::new(RecName::Returns(n.clone()), None))
        }
        FanOut::Free { .. } | FanOut::Ends { .. } => None,
    }
}

/// What closing a batch of solved unknowns has left to do, last first: a
/// chain of systems each closed by the one before is as long as the input,
/// so it is a list and not a recursion.
enum CloseStep {
    /// Solved names, already out of the tables, to close over the equations.
    Names(Vec<(u32, Option<InferredType>)>),
    /// Look for a set-aside system the last close left closed.
    SetAside,
    /// The frame a given-up group was read from, if it is still set aside.
    LeftOver(u32, InferredType),
    /// Closed names to read into the remembered answers holding them.
    Holders(Vec<(u32, Option<InferredType>)>),
}

impl CloseStep {
    /// The unknowns a system solved: no longer set aside, then closed, once.
    /// The one way a solved unknown leaves the tables.
    fn solved(values: Vec<(u32, Option<InferredType>)>) -> CloseStep {
        super::solver::engine::forget_solved(&values.iter().map(|(k, _)| *k).collect::<Vec<_>>());
        CloseStep::Names(values)
    }
}

impl QueryState {
    /// The write folds kept under `fk` that a read laying `laid` continues.
    fn write_folds_of(&self, home: &FoldHome, fk: &WriteFoldKey, laid: &[usize]) -> Vec<KeptWriteFold> {
        match home {
            FoldHome::Run => longest_first(laid, |slot| {
                let key = (fk.clone(), slot);
                let kept = self.write_folds.get(&key).or_else(|| self.earlier_write_folds.get(&key))?;
                // A shape that names what has a value since is laid afresh.
                (!kept.0.values().any(|t| t.passes_named().iter().any(|n| self.settled.contains_key(n)))).then(|| kept.clone())
            }),
            FoldHome::Memo(stamp) => with_current_memo(stamp, |memo| {
                longest_first(laid, |slot| match memo.get(&MemoKey::WriteFold(fk.clone(), slot)) {
                    Some((MemoAnswer::WriteFold(fold), effect, paid)) => Some((std::sync::Arc::clone(fold), std::sync::Arc::clone(effect), paid.clone())),
                    _ => None,
                })
            })
            .unwrap_or_default(),
        }
    }

    fn keep_write_fold(&mut self, home: &FoldHome, fk: WriteFoldKey, fold: WriteFold, effect: &std::sync::Arc<ChaseTrace>, paid: Paid) {
        // An unknown is of this run alone, and the memo outlives it.
        if matches!(home, FoldHome::Memo(_)) && fold.values().any(|t| !t.passes_named().is_empty()) {
            crate::util::ghost_stats::count("write_fold.names_an_unknown");
            return;
        }
        crate::util::ghost_stats::count("write_fold.stored");
        let slot = write_fold_slot(fold.laid.len);
        let fold = std::sync::Arc::new(fold);
        match home {
            FoldHome::Memo(stamp) => fold_memo_insert(stamp, MemoKey::WriteFold(fk, slot), MemoAnswer::WriteFold(fold), effect, paid),
            FoldHome::Run => {
                if let Some((effect, paid)) = paid.filed(effect) {
                    self.write_folds.insert((fk, slot), (fold, effect, paid));
                }
            }
        }
    }

    /// The memo, kept to the answers any fresh run given `exits` computes the
    /// same: clean, naming no unknown but the free ones and those.
    fn take_edge_memo(&mut self, scoped: bool, under: Option<usize>, exits: super::solver::engine::Exits) -> EdgeMemo {
        let (mut answers, mut by_reads) = (std::mem::take(&mut self.earlier), std::mem::take(&mut self.earlier_by_reads));
        for (key, entry) in std::mem::take(&mut self.memo) {
            let holds = entry.2 == Taint::CLEAN && match &*entry.0 {
                ReducedValue::Type(t) => t.passes_named().iter().all(|p| exits.hold(*p)),
                ReducedValue::Effects(_) | ReducedValue::None => true,
            };
            if !holds {
                continue;
            }
            if let Some((effect, paid)) = Paid::of(entry.3.clone()).filed(&self.settled(&entry.1)) {
                by_reads.insert(&(key.0.clone(), key.1.clone(), scoped, under), &entry.0, &effect, paid);
            }
            answers.insert(key, entry);
        }
        let mut write_folds = std::mem::take(&mut self.earlier_write_folds);
        let made = std::mem::take(&mut self.write_folds).into_iter();
        write_folds.extend(made.filter(|(_, (fold, ..))| fold.values().all(|t| t.passes_named().iter().all(|p| exits.hold(*p)))));
        EdgeMemo { answers, by_reads, write_folds, exits }
    }

    /// An earlier run's answer to `key`'s question under other binders, none
    /// of which it read. The read audit scores such answers, so under it none
    /// is served.
    fn earlier_by_reads(&self, key: &VisitedKey, q: &ReducerQuery) -> Option<Box<ReadKeyedEntry>> {
        if self.earlier_by_reads.answers.is_empty() || self.on_path(key) || super::read_audit::enabled() {
            return None;
        }
        let find = |key: VisitedKey| self.earlier_by_reads.find(&fold_memo_key(key, q), SHARED_ONLY_UNDER_ONE_DEMAND);
        let found = find(key.clone()).or_else(|| find(at_its_point(key, q)?))?;
        found.paid.serve().then_some(found)
    }

    /// The answer this query, or an earlier run it follows, has for `key`.
    fn remembered(&self, key: &PathMemoKey) -> Option<&MemoEntry> {
        self.memo.get(key).or_else(|| self.earlier.get(key))
    }

    /// Where this query holds an answer to `key`'s question asked with other
    /// binders, none of which it read (`ReadKeyed`), nor may yet: one cut at
    /// a frame still open owes that frame's reads (`CutRead`). One that rests
    /// on what a walk gives other calls (`takes_anothers_answer`) is no other
    /// question's either. Asked again as it was, it is what the pass holds.
    fn answered_by_reads(&self, key: &VisitedKey, q: &ReducerQuery) -> Option<PathMemoKey> {
        if self.memo_by_reads.is_empty() || super::read_audit::enabled() {
            return None;
        }
        let find = |key: VisitedKey| {
            let fk = fold_memo_key(key, q);
            self.memo_by_reads.get(&audit_base(&fk))?.iter().find_map(|(read, by)| by.get(&bound_to(&fk, *read)).filter(|at| self.memo.get(*at).is_some_and(|(_, effect, ..)| !self.takes_anothers_answer(&effect.cuts))))
        };
        find(key.clone()).or_else(|| find(at_its_point(key, q)?)).cloned()
    }

    /// Whether an answer cut at `cuts`, or at what the frames they name were
    /// cut at, holds what a walk gives other calls and is not known to give
    /// this one (`Assumed`): the walk is open, or came out otherwise.
    fn takes_anothers_answer(&self, cuts: &[CutRead]) -> bool {
        let mut seen: super::QuerySet<CutRead> = Default::default();
        let mut left = cuts.to_vec();
        while let Some(cut) = left.pop() {
            if !seen.insert(cut) {
                continue;
            }
            let closed = self.closed.get(&cut.frame);
            let own = match cut.assumed {
                Assumed::Nothing => true,
                Assumed::OfWalk => closed.is_some() && matches!(self.read_of_walks.get(&cut.frame), Some(WalksRead::Known(true))),
                Assumed::Outright => false,
            };
            if !own {
                return true;
            }
            left.extend(closed.into_iter().flat_map(|c| c.cuts.iter().copied()));
        }
        false
    }

    /// File where `at` holds its answer by what the answer read.
    fn file_by_reads(&mut self, at: &PathMemoKey, q: &ReducerQuery, effect: &ChaseTrace) {
        let owed = effect.cuts.iter().fold(super::Binders::NONE, |b, c| b.union(c.binders));
        let read = effect.keyed_reads().union(owed).intersect(KEYED_BINDERS).union(SHARED_ONLY_UNDER_ONE_DEMAND);
        if read == KEYED_BINDERS {
            return;
        }
        let fk = fold_memo_key(at.0.clone(), q);
        let filed = self.memo_by_reads.entry(audit_base(&fk)).or_default();
        let by = match filed.iter().position(|(b, _)| *b == read) {
            Some(i) => i,
            None => {
                filed.push((read, Default::default()));
                filed.len() - 1
            }
        };
        filed[by].1.insert(bound_to(&fk, read), at.clone());
    }

    /// A cross-file fan-out as a node of its own, keyed WITHOUT the bag. Each
    /// file the fan-out reaches is consulted by a chase of its own bag, and
    /// that chase reaches this same fan-out when the file cannot answer
    /// locally; keyed by the bag, every file re-walked every other one
    /// (FHEM's 534 `main` files nested 512 deep per query). Off the path the
    /// first walk's answer serves the query. On the path, a fan-out that
    /// `returns` answers its name, as a callable's own frame does
    /// (`query_rec`): a file that could not answer locally says only that
    /// name, which is no answer of its own (`own_answer`), and one whose
    /// answer holds the fan-out's holds the name. Any other fan-out is
    /// skipped there, and the frame that owns it walks the remaining files:
    /// a class ladder takes its first rung that answers, so a name there
    /// would stand in place of what the asking bag holds itself.
    fn fan_out_node(
        &mut self,
        q: Option<&ReducerQuery>,
        key: FanOutKey,
        args: Option<super::reducers::ArgTypes>,
        programs: Option<u64>,
        returns: Option<Closing>,
        system: Option<(&ReducerRegistry, &WitnessBag, &ReducerQuery)>,
        walk: impl FnOnce(&mut Self, u32) -> Option<ReducedValue>,
    ) -> Option<ReducedValue> {
        // Remembered per argument types; met on the path whatever they are,
        // as `query_rec`'s memo and cycle guard are. A fan-out asks other
        // files, so the types alone key it (`CallArgs::types_key`). A round
        // call is another question than the call it comes back round to.
        let on_path = (key.clone(), args.as_ref().and_then(|t| t.round()));
        let memo_key = (key.clone(), args, programs);
        // A fan-out on the path is met there whatever its arguments, so a
        // remembered answer under other arguments does not stand in for
        // the recurrence (`on_path`).
        if let Some((v, effect, taint)) = self.fan_out_memo.get(&memo_key).filter(|_| !self.fan_outs.contains_key(&on_path)) {
            let (v, effect, taint) = (std::sync::Arc::clone(v), std::sync::Arc::clone(effect), *taint);
            self.replay_hit(q, &effect, taint);
            return (*v != ReducedValue::None).then(|| (*v).clone());
        }
        let framed = self.frame(q, |s| &mut s.fan_outs, &on_path, |s, pos| {
            s.fan_out_args.insert(pos, (memo_key.1.clone(), false));
            let v = walk(s, pos);
            s.fan_out_args.remove(&pos);
            let named = s.frame_names.get(&pos).copied();
            match (named, &returns) {
                (Some(name), Some(closing)) => {
                    use super::solver::engine as eng;
                    // A fan-out recurring on itself is a frame like any
                    // other: an operation on its name made an unknown of
                    // the system closing here, solved with it, or the
                    // group gives up as one.
                    let v = match (v, system) {
                        (Some(ReducedValue::Type(t)), _) if eng::aux_holding(name).is_empty() && !eng::reaches_unknown(&t) => Some(ReducedValue::Type(t)),
                        (Some(r @ ReducedValue::Type(_)), Some((reg, bag, q))) => {
                            let r = s.solve_frame_system(reg, bag, name, r, q, false, fan_out_name(&key)).unwrap_or_else(|v| v);
                            if eng::is_deferred(name) {
                                s.unname_frame(pos);
                                return s.close_named(name, closing, |_| Some(r));
                            }
                            Some(r)
                        }
                        (Some(ReducedValue::Type(t)), None) => Some(ReducedValue::Type(s.bail_group(name, &t, closing))),
                        (v, _) => v,
                    };
                    // Only a file holding the callable answers the
                    // fan-out's own name (`own_answer`): a body that calls
                    // itself and nothing else, whose value is the least.
                    let body = FrameBody::of(v.as_ref().unwrap_or(&ReducedValue::None), name);
                    s.unname_frame(pos);
                    s.close_named(name, closing, |s| s.close_pass_over(name, body, closing, fan_out_name(&key)).map(ReducedValue::Type))
                }
                (Some(name), None) => {
                    s.unname_frame(pos);
                    super::solver::engine::frame_closes(name);
                    v
                }
                (None, _) => v,
            }
        });
        let Framed { value: v, effect, taint, cut, .. } = match framed {
            Ok(framed) => framed,
            Err(at) => {
                returns?;
                if let Some((asked, otherwise)) = self.fan_out_args.get_mut(&at) {
                    *otherwise |= *asked != memo_key.1;
                }
                let name = self.frame_name(at);
                return Some(ReducedValue::Type(InferredType::pending(name)));
            }
        };
        if let Some(v) = &v {
            self.note_holder(v, || Holder::FanOut(memo_key.clone()), || fan_out_name(&memo_key.0));
        }
        self.assumed.extend(effect.ends_with().map(|(of, how)| AssumedBy { until: of, of, how, entry: CutEntry::FanOut(memo_key.clone()) }));
        let stored = self.remembered_taint(taint, cut, CutEntry::FanOut(memo_key.clone()));
        self.fan_out_memo
            .insert(memo_key, (std::sync::Arc::new(v.clone().unwrap_or(ReducedValue::None)), effect, stored));
        v
    }

    /// What one of the files of the fan-out at `pos` answered, without the
    /// fan-out's own name among the values it may be. One that answered only
    /// that name said nothing where it does not hold the callable: it asked
    /// the other files in place of answering. Where it does (`defines`), its
    /// body comes back only through itself, and the name says so, unless a
    /// call on the way passed other arguments: what that one answers was
    /// never asked.
    fn own_answer(&self, pos: u32, v: ReducedValue, defines: impl FnOnce() -> bool) -> ReducedValue {
        match (self.frame_names.get(&pos), v) {
            (Some(&name), ReducedValue::Type(t)) => match t.without_pass(name) {
                Some(rest) => ReducedValue::Type(rest),
                None if self.fan_out_args.get(&pos).is_some_and(|(_, otherwise)| !otherwise) && defines() => ReducedValue::Type(t),
                None => ReducedValue::None,
            },
            (_, v) => v,
        }
    }

    /// Compute the subtree of the frame `key` names, or close a cut at it when
    /// it is already on the path (`Err` with its path position). `path` is the frame family's
    /// on-path table.
    fn frame<K: std::hash::Hash + Eq + Clone, T>(
        &mut self,
        q: Option<&ReducerQuery>,
        path: fn(&mut Self) -> &mut super::QueryMap<K, u32>,
        key: &K,
        body: impl FnOnce(&mut Self, u32) -> T,
    ) -> Result<Framed<T>, u32> {
        if let Some(&at) = path(self).get(key) {
            self.close_cut_at(at);
            self.owe_cut_at(at, q);
            return Err(at);
        }
        let _open = crate::util::query_budget::open_question(cost_key(key));
        let truncations_before = query_rec_truncations();
        let (pos, outer_low) = self.enter_frame();
        let outer_short = std::mem::replace(&mut self.short, false);
        path(self).insert(key.clone(), pos);
        self.push_effect(q);
        self.name_path_frame(pos);
        if let Some(InferredType::FirstParam { package }) = q.and_then(|q| q.keyed().receiver.as_ref()) {
            if !self.path_selves.iter().any(|(_, c)| c == package) {
                self.path_selves.push((pos, package.clone()));
            }
        }
        let v = body(self, pos);
        if self.path_selves.last().is_some_and(|(at, _)| *at == pos) {
            self.path_selves.pop();
        }
        let effect = self.pop_effect(q);
        path(self).remove(key);
        let serial = self.path_frames[pos as usize];
        let (taint, cut) = self.leave_frame(pos, outer_low, truncations_before);
        self.forget_assumed(pos, q.map(class_order));
        let short = self.short;
        self.refile_cut_at(pos, taint, cut, short);
        self.short |= outer_short;
        Ok(Framed { value: v, serial, effect, taint, cut, short })
    }

    /// A memoized subtree reached again: its taint joins the open mark, and
    /// its effect the open frame's.
    fn replay_hit(&mut self, q: Option<&ReducerQuery>, effect: &ChaseTrace, taint: u32) {
        self.low_cut = self.low_cut.min(taint);
        self.replay(q, effect);
        if let Some(q) = q {
            self.settle_pending_reads(q);
        }
    }

    /// `q` is answered with no frame of its own (a memo hit, the depth
    /// cap): what was read on it while it was built is the open frame's.
    fn settle_pending_reads(&mut self, q: &ReducerQuery) {
        let pending = q.take_reads();
        if pending.is_empty() {
            return;
        }
        let handed = self.passed_into_open(query_id(q), q.passed());
        let open = self.open_effect();
        open.effect.reads = open.effect.reads.union(pending.intersect(handed));
    }

    /// The taint an answer is remembered under: a path answer keeps the
    /// position of the frame it depends on, and is filed there to leave
    /// with it.
    fn remembered_taint(&mut self, taint: u32, cut: u32, entry: CutEntry) -> u32 {
        if taint != Taint::PATH {
            return taint;
        }
        self.cut_at.entry(cut).or_default().push(entry);
        cut
    }

    /// The frame at `pos` has closed with `taint` (its subtree cut at
    /// `cut`). What it shaped and still holds was computed in the pass the
    /// frame kept (earlier passes' answers were dropped), so an answer that
    /// names no pass now depends on what the frame depended on: nothing
    /// above when the frame closed clean, the frame it was cut at otherwise
    /// (`promote_solved`'s rule). One beneath a pass that ended short may read
    /// other than a fresh walk would, and leaves.
    ///
    /// One that still names a pass leaves too where the frame closed for good:
    /// nothing is left to settle the name. Where the frame was set aside for a
    /// system above, the name is an unknown of that system and the answer one
    /// of its equations, settled when the system closes (`close_holders`).
    /// Asked again it would be that equation under a new name, and so would
    /// everything beneath it: each read past an inner loop would walk the
    /// outer loop's body once more. An answer that also rests on a guess
    /// about how a call ends (any taint but `PATH`) is no such equation.
    fn refile_cut_at(&mut self, pos: u32, taint: u32, cut: u32, short: bool) {
        let Some(entries) = self.cut_at.remove(&pos) else { return };
        let system_waits = self.system_waits(taint, pos);
        let settled = match taint {
            Taint::PATH => cut,
            taint => taint,
        };
        for entry in entries {
            let slot = match &entry {
                CutEntry::Memo(key) => self.memo.get_mut(key).map(|(v, _, t, _)| (&**v, t)),
                CutEntry::FanOut(key) => self.fan_out_memo.get_mut(key).map(|(v, _, t)| (&**v, t)),
                CutEntry::SlotOwners(key) => {
                    drop(self.slot_indices.remove(key));
                    continue;
                }
            };
            let Some((value, t)) = slot.filter(|(_, t)| **t == pos) else { continue };
            let named = matches!(value, ReducedValue::Type(v) if !super::solver::engine::names_no_open_system(v));
            if short || named && !system_waits {
                match &entry {
                    CutEntry::Memo(key) => drop(self.memo.remove(key)),
                    CutEntry::FanOut(key) => drop(self.fan_out_memo.remove(key)),
                    CutEntry::SlotOwners(_) => {}
                }
                continue;
            }
            let next = settled;
            *t = next;
            if next != Taint::PATH && next != Taint::CLEAN && next != Taint::TRUNCATED {
                self.cut_at.entry(next).or_default().push(entry);
            }
        }
    }

    /// A name for one fixpoint's recurrence, unlike any other this query
    /// hands out: an answer that outlives its pass in the memo holds a name
    /// no later pass binds.
    fn name_pass(&mut self) -> u32 {
        self.passes_named += 1;
        // Unique on the thread, not only in this query: a query nested in
        // this one (another file's answer) logs its passes in the same
        // tables (`pass_begins`, the solver's frames).
        PASS_NAMES.with(|n| {
            let v = n.get();
            // Below the free names, as every frame name is.
            n.set(if v + 1 >= super::solver::engine::FREE_BASE { 1 } else { v + 1 });
            v
        })
    }

    /// `v` answered a question the innermost open frame asked.
    fn answered_beneath(&mut self, v: &std::sync::Arc<ReducedValue>) {
        if let Some(open) = self.beneath.last_mut() {
            open.push(std::sync::Arc::clone(v));
        }
    }

    /// The name of the frame at `pos` (`frame_names`), given one on first
    /// asking.
    fn frame_name(&mut self, pos: u32) -> u32 {
        if let Some(&name) = self.frame_names.get(&pos) {
            return name;
        }
        let name = self.name_pass();
        self.frame_names.insert(pos, name);
        super::solver::engine::frame_opens(name);
        // The frame's body is chased once: what it asks of the name it was
        // just handed is logged from here (the solver takes it only where
        // every operation on the name is a term, `pass_opaque`).
        crate::model::file_analysis::pass_begins(name);
        name
    }

    /// Whether the frame that closed at `pos` with `taint` was set aside for a
    /// system above it: what still holds its name is one of that system's
    /// equations, settled with it.
    fn system_waits(&self, taint: u32, pos: u32) -> bool {
        taint == Taint::PATH && self.set_aside == self.path_frames.get(pos as usize).copied()
    }

    /// The frame at `pos` has its answer and goes by its name no longer. The
    /// one way a name is given up, so how the frame closed is always known to
    /// what was remembered beneath it (`refile_cut_at`).
    fn unname_frame(&mut self, pos: u32) {
        if self.frame_names.remove(&pos).is_some_and(super::solver::engine::is_deferred) {
            self.set_aside = Some(self.path_frames[pos as usize]);
        }
    }

    /// Ask a round call for `passed` beneath the frame named `with`: its
    /// arguments, held.
    fn round_call(&mut self, passed: &super::reducers::PassedArgs, whole: bool, plain: bool, with: u32) -> super::reducers::PassedArgs {
        let names: Vec<u32> = passed.iter().map(|t| {
            let name = self.name_pass();
            // What the calls still to come pass joins it: it is no value
            // before the round call's own system is solved.
            super::solver::engine::defer_frame(name, t.clone());
            super::solver::engine::waits_for(name, with);
            name
        }).collect();
        let round = self.name_pass();
        let mut held = passed.held(&names, round);
        // Nothing joins a place that holds anything.
        for (h, t) in held.iter_mut().zip(passed.iter()) {
            if matches!(t, InferredType::Unknown) {
                *h = InferredType::Unknown;
            }
        }
        self.round_named.insert(round, self.rounds.0.len());
        self.rounds.0.push(RoundCall { names, passed: passed.clone(), met: Default::default(), whole, plain, read_with: Default::default(), with, at: 0, walked_in: Vec::new() });
        held
    }

    /// The frame of the callable `q` asks opens at `pos`: what the calls
    /// that come back round to it are to find.
    fn enter_callable(&mut self, bag: &WitnessBag, q: &ReducerQuery, key: &VisitedKey, pos: u32) -> Option<CallableEntered> {
        let args = q.keyed().args;
        if !q.attachment.answers_a_return() {
            return None;
        }
        Some(match args.round().and_then(|n| self.round_named.get(&n).copied()) {
            Some(round) => {
                let name = self.frame_name(pos);
                let asked = round_key(bag, q, key);
                self.rounds.0[round].at = pos;
                let serial = self.path_frames[pos as usize];
                self.rounds.0[round].walked_in.push(serial);
                // What it looked at is asked once it has closed (`looked_at`).
                self.cut_frames.insert(serial);
                self.rounds_open.entry(asked.clone()).or_default().push((name, round));
                CallableEntered::Round(asked)
            }
            None => {
                let passed = args.of_a_call();
                self.entered_with.insert(pos, EnteredWith { on: key.2.clone(), passed });
                let body = body_key(bag, q, key);
                self.bodies_open.entry(body.clone()).or_default().push(pos);
                CallableEntered::Call(pos, body)
            }
        })
    }

    /// The body of the callable `q` asks is walked from here: what it calls
    /// is met under it (`Dispatches`).
    fn walks_callable(&mut self, q: &ReducerQuery) -> Option<usize> {
        if !q.attachment.answers_a_return() {
            return None;
        }
        let keyed = q.keyed();
        let args = keyed.args;
        let round = args.round().and_then(|n| self.round_named.get(&n).copied());
        let walked = Walked { att: q.attachment.clone(), on: receiver_key(keyed.receiver), demand: keyed.demand, args: args.of_a_call(), round, name: None };
        Some(self.dispatches.enter(MetUnder::Frame(walked)))
    }

    fn leave_callable(&mut self, entered: Option<CallableEntered>) {
        match entered {
            None => {}
            Some(CallableEntered::Call(pos, body)) => {
                self.entered_with.remove(&pos);
                self.bodies_open.get_mut(&body).and_then(Vec::pop);
            }
            Some(CallableEntered::Round(key)) => drop(self.rounds_open.get_mut(&key).and_then(Vec::pop)),
        }
    }

    /// The frame named `name` has answered: its pass asks nothing more.
    fn end_rounds(&mut self, name: u32) {
        crate::model::file_analysis::pass_ends(name);
    }

    /// Note a remembered answer under each pass it holds by name, whatever
    /// its taint: an answer holding a name is settled when the name closes.
    fn note_holder(
        &mut self,
        value: &ReducedValue,
        holder: impl Fn() -> Holder,
        name: impl FnOnce() -> Option<crate::model::file_analysis::DefName>,
    ) {
        let passes = match value {
            ReducedValue::Type(t) => t.passes_named(),
            ReducedValue::Effects(_) | ReducedValue::None => return,
        };
        if !passes.is_empty() {
            let id = self.holder_id(holder(), name);
            // an unknown a question answers whole is that question's value,
            // whether or not a cycle was entered there
            let whole = match value {
                ReducedValue::Type(InferredType::Pending { pass }) => Some(*pass),
                ReducedValue::Type(_) | ReducedValue::Effects(_) | ReducedValue::None => None,
            };
            if let (Some(pass), Some(n)) = (whole, self.holder_names[id as usize].clone()) {
                self.name_unknown(pass, n);
            }
            for pass in passes {
                self.holders.entry(pass).or_default().push(id);
            }
        }
    }

    /// Remember what candidate file `path` answers for `key` in the tiers
    /// that outlive this query: now, or when every pass it names has closed.
    /// `read`: the binders of the key the answer was read from.
    fn remember_candidate(
        &mut self,
        idx: &dyn crate::model::file_analysis::CrossFileLookup,
        path: &std::path::Path,
        memo_q: &ReducerQuery,
        key: &super::ConsultVerdictKey,
        node: Option<std::sync::Arc<crate::util::query_budget::CostNode>>,
        value: &ReducedValue,
        read: super::Binders,
        effect: Option<std::sync::Arc<ChaseTrace>>,
    ) {
        // A round call is this query's: its unknowns are named in no other.
        if memo_q.keyed().args.round().is_some() {
            return;
        }
        // A refusal anywhere in the walk open around it may be in it: kept
        // for this query only.
        if self.open_effect().effect.refused || effect.as_ref().is_some_and(|e| e.refused) {
            crate::util::ghost_stats::count("session.memo_refused_walk");
            return;
        }
        // So is an answer that assumed something for good of a frame still
        // open.
        // TODO(assumed-across-files): one that read a walk made for other
        // calls too (`Assumed::OfWalk`) is kept, though within a file such an
        // answer goes unless the walk gave it its own (`forget_assumed`).
        if self.open_effect().effect.assumes_outright() {
            crate::util::ghost_stats::count("session.memo_assumed_walk");
            return;
        }
        let paid = Paid::of(node);
        let named = match value {
            ReducedValue::Type(t) if !self.frame_names.is_empty() => t.passes_named(),
            ReducedValue::Type(_) | ReducedValue::Effects(_) | ReducedValue::None => Vec::new(),
        };
        if named.is_empty() {
            if let Some(began) = self.began {
                super::session::remember_candidate_answer(idx, began, path, memo_q, value, read, effect, paid.clone());
            }
            remember_sweep(idx, path, key, value, read, paid);
            return;
        }
        let at = self.unsettled_candidates.len();
        self.unsettled_candidates.push(Some(UnsettledCandidate {
            path: path.to_path_buf(),
            key: key.clone(),
            value: std::sync::Arc::new(value.clone()),
            keyed: memo_q.passed().intersect(KEYED_BINDERS),
            effect,
            paid,
        }));
        let id = self.holder_id(Holder::Candidate(at), || None);
        for pass in named {
            self.holders.entry(pass).or_default().push(id);
        }
    }

    /// Unknown `u` is the value of what `n` names. One that is the value of
    /// several goes by the least, whichever is met first.
    fn name_unknown(&mut self, u: u32, n: crate::model::file_analysis::DefName) {
        let least = self.unknown_names.entry(u).or_insert_with(|| n.clone());
        if n < *least {
            *least = n;
        }
    }

    /// What the unknown `u` is the value of, where one thing is known to be:
    /// a recursion closed on it is written by that.
    fn name_of(&self, u: u32) -> Option<crate::model::file_analysis::DefName> {
        self.unknown_names.get(&u).cloned()
    }

    /// What the unknown `u` goes by in the names of what a system solves
    /// (`GoesBy`).
    fn goes_by(&self, u: u32) -> crate::model::file_analysis::GoesBy {
        let mut called = crate::model::file_analysis::GoesBy::by(self.name_of(u));
        for &id in self.holders.get(&u).into_iter().flatten() {
            let Some(name) = &self.holder_names[id as usize] else { continue };
            if let Some(ReducedValue::Type(t)) = self.holder_value(id).map(|v| &**v) {
                called.on_the_way(u, t, name);
            }
        }
        called.told()
    }

    fn holder_id(&mut self, h: Holder, name: impl FnOnce() -> Option<crate::model::file_analysis::DefName>) -> u32 {
        if let Some(&id) = self.holder_ids.get(&h) {
            return id;
        }
        let id = self.holder_table.len() as u32;
        self.holder_table.push(h.clone());
        self.holder_names.push(name());
        self.holder_ids.insert(h, id);
        id
    }

    /// The frame or call a round call `q` is solved with
    /// (`RoundCall::with`): nothing of it is filled or solved before.
    fn waits_with(&self, q: &ReducerQuery) -> Option<u32> {
        let round = q.keyed().args.round().filter(|_| q.attachment.answers_a_return())?;
        self.round_named.get(&round).map(|&r| self.rounds.0[r].with)
    }

    /// `t`, a value over unknowns that hold no frame open above, solved as a
    /// frame of its own.
    fn solve_own(&mut self, reg: &ReducerRegistry, bag: &WitnessBag, t: InferredType, q: &ReducerQuery) -> InferredType {
        use super::solver::engine as eng;
        let name = self.name_pass();
        eng::frame_opens(name);
        crate::model::file_analysis::pass_begins(name);
        let solved = self.solve_frame_system(reg, bag, name, ReducedValue::Type(t), q, true, None).unwrap_or_else(|v| v);
        match self.close_named(name, &Closing::of(q), |_| Some(solved)) {
            Some(ReducedValue::Type(t)) => t,
            Some(ReducedValue::Effects(_) | ReducedValue::None) | None => InferredType::Unknown,
        }
    }

    /// The frame `name` closes with `result`, its body chased once. Where
    /// the body (or an aux unknown of it) holds an operation on the frame's
    /// own name, or `rounds` says the frame recurred through a loop, the
    /// order-free solver solves the system: `Ok` with the frame's least
    /// value, every aux unknown closed over its own. `Err` with the value
    /// to go on with when the system is no whole equation (an operation
    /// with no term, a frame still open above): the aux unknowns that hold
    /// the frame read the top there, counted, never dropped.
    /// `naming`: what the frame is the value of, as `close_pass_over` names
    /// it.
    #[allow(clippy::too_many_arguments)]
    fn solve_frame_system(
        &mut self,
        reg: &ReducerRegistry,
        bag: &WitnessBag,
        name: u32,
        result: ReducedValue,
        q: &ReducerQuery,
        rounds: bool,
        naming: Option<crate::model::file_analysis::DefName>,
    ) -> Result<ReducedValue, ReducedValue> {
        self.solve_frame_untyped(reg, bag, name, result, q, rounds, naming, super::solver::engine::Untyped::Refused, Default::default())
    }

    #[allow(clippy::too_many_arguments)]
    fn solve_frame_untyped(
        &mut self,
        reg: &ReducerRegistry,
        bag: &WitnessBag,
        name: u32,
        result: ReducedValue,
        q: &ReducerQuery,
        rounds: bool,
        naming: Option<crate::model::file_analysis::DefName>,
        untyped: super::solver::engine::Untyped,
        mut typed: super::solver::engine::TypedLazies,
    ) -> Result<ReducedValue, ReducedValue> {
        use super::solver::engine as eng;
        if let Some(n) = naming {
            self.name_unknown(name, n);
        }
        let count = |what: &str| {
            let tag = format!("solver.frame.{what}");
            crate::util::ghost_stats::count(&tag);
            crate::util::ghost_stats::count_for_file(&tag, 1);
        };
        // A frame set aside for an outer system answers its own name until
        // that system is solved.
        if eng::is_deferred(name) {
            return Ok(result);
        }
        let result = self.read_settled(result, q);
        // A frame that answers nothing says nothing about its value, so the
        // equations that hold its name read the top there. They are solved
        // with it here, or set aside with the frame still open above; the
        // frame's own answer stays "nothing" either way, as it is for a
        // question asked outside the cycle.
        if !matches!(result, ReducedValue::Type(_)) {
            if !eng::aux_holding(name).is_empty() {
                let _ = self.solve_frame_system(reg, bag, name, ReducedValue::Type(InferredType::Unknown), q, rounds, None);
            }
            return Err(result);
        }
        // A lazy right side the system holds stays a term until the solve
        // looks into it (`Unspelled::Lazy`, below).
        let ReducedValue::Type(mut t) = result else { return Err(result) };
        self.settle_body(&mut t, q);
        let t = &mut t;
        let holding = eng::aux_holding(name);
        // A frame that recurs outside any loop closes as its body's μ
        // (`close_pass`, exact for a term in its own name) unless an
        // operation on its name made an aux unknown. A body that holds its
        // own name in a slot beside a frame still open above has no μ of
        // its own yet: one cycle is one system.
        let binds_beside_open = |t: &InferredType| {
            t.without_pass(name).is_some_and(|rest| rest.passes_named().contains(&name)) && eng::holds_frame_open_above(name, t)
        };
        let round = self.waits_with(q);
        if round.is_none() && !rounds && holding.is_empty() && !eng::reaches_unknown(t) && !binds_beside_open(t) {
            return Err(ReducedValue::Type(t.clone()));
        }
        // A system holding a frame still open above is one of that frame's
        // systems, whatever else it is: set aside, solved with it (or given
        // up with it), never solved nor given up alone.
        // So is a round call's (`RoundCall::with`).
        if round.is_some() {
            return Ok(set_aside(name, t, round));
        }
        if eng::holds_frame_open_above(name, t) {
            return Ok(set_aside(name, t, None));
        }
        let opaque = crate::model::file_analysis::pass_opaque(name);
        let gap = match opaque {
            Some(why) => Some(why.to_string()),
            None => match self.fill_sends(reg, bag, name, t, q) {
                Ok(()) => None,
                // The system waits for a frame open above it, and is one of
                // that frame's, as a body holding it is; or for a free name,
                // and is solved where a reader binds it.
                Err(SendGap::Open) => {
                    return Ok(set_aside(name, t, None));
                }
                Err(SendGap::Why(why)) => Some(why.to_string()),
            },
        };
        let why = match gap {
            Some(why) => why,
            // A loop over what another file answers is its reader's to
            // solve, who can ask: here the answer could only be anything.
            None if q.context.is_some_and(|c| c.index.holds_exits()) && eng::left_to_its_reader(name, t) => {
                return Ok(set_aside(name, t, None));
            }
            None => match eng::solve_frame(name, t, super::reducers::class_order(q), untyped, &|k| self.goes_by(k)) {
                // Which right sides an earlier question typed is the order
                // the questions came in: each one the solve looks into is
                // typed, and the system solved again.
                Err(eng::Unspelled::Lazy(names)) => {
                    count("typed_lazy");
                    let ctx = q.context;
                    let (t, untyped) = match eng::type_lazies(name, t, &names, &mut typed, class_order(q), &mut |l| reg.force_lazy(bag, ctx, self, l)) {
                        Some(t) => (t, eng::Untyped::Refused),
                        None => (t.clone(), eng::Untyped::Anything),
                    };
                    return self.solve_frame_untyped(reg, bag, name, ReducedValue::Type(t), q, rounds, None, untyped, typed);
                }
                Ok((frame, auxes)) => {
                    count("solved");
                    if frame.is_some() {
                        self.solver_closed.insert(name);
                    }
                    self.solver_closed.extend(auxes.iter().filter(|(_, v)| v.is_some()).map(|(k, _)| *k));
                    let closing = Closing::of(q);
                    // A frame set aside into this system is spelled as every
                    // answer is, whichever frame of the group closed it.
                    let mut auxes = auxes;
                    canonical_all(auxes.iter_mut().filter(|(k, _)| !eng::is_aux(*k)).filter_map(|(_, v)| v.as_mut()), class_order(q));
                    // Solved, so no longer set aside: then closed, once.
                    self.solved(auxes, &closing);
                    let frame = frame.map(|sol| canonical(&sol, q));
                    // A system whose least value is nothing: the frame
                    // never gives one (`sub tree { [1, tree()] }`). Only an
                    // evaluation keeps that `Never` past the query.
                    let least_value = || match q.attachment.asks_effects() {
                        true => no_answer(q),
                        false => ReducedValue::Type(least()),
                    };
                    return Ok(frame.map_or_else(least_value, ReducedValue::Type));
                }
                // The body holds a frame still open above: its equation is
                // one of that frame's system, solved with it.
                Err(eng::Unspelled::Foreign(p)) if p != name && (eng::frame_open(p) || eng::is_deferred(p) || eng::is_free(p) || eng::is_standing(p)) => {
                    return Ok(set_aside(name, t, None));
                }
                Err(eng::Unspelled::Foreign(p)) => format!("foreign.{}", eng::foreign_kind(p)),
                Err(eng::Unspelled::Refused(_)) => "refused".into(),
                Err(eng::Unspelled::Spent) => "spent".into(),
            },
        };
        count(&format!("fallback.{why}"));
        Err(ReducedValue::Type(self.bail_group(name, t, &Closing::of(q))))
    }

    /// The group of frame `name` (body `t`) gives up as one: every frame of
    /// it answers its own body with every unknown of the group read as the
    /// top (this frame's own name too, `bailed`), whichever frame the asker
    /// met first; an aux unknown, an operation on the top, reads the top.
    /// The group's names with those values, and `t` so read.
    fn group_at_top(&mut self, name: u32, t: &InferredType, order: &dyn crate::model::file_analysis::TypeOrder) -> (Vec<(u32, Option<InferredType>)>, InferredType) {
        use super::solver::engine as eng;
        self.gave_up = true;
        let mut group = eng::system(name, t);
        group.extend(eng::aux_holding(name));
        group.sort_unstable();
        group.dedup();
        let in_group = |p: u32| p == name || group.contains(&p);
        let top = |t: &InferredType| match t {
            InferredType::Pending { pass } if in_group(*pass) => Some(InferredType::Unknown),
            _ => None,
        };
        // A spent query rewrites nothing (`rewrite_node`), so it cannot read
        // the group's names as the top inside a value: it reads each whole
        // value as the top, which is above that, as `close_pass` does. The
        // rewrites spend too, so whether it is spent is asked of each.
        let read_top = |t: InferredType| {
            let read = t.rewrite_marked(NodeMark::Pass, order, &mut |_| None, &mut |n| top(n)).unwrap_or(t);
            match crate::util::query_budget::spent().is_some() {
                true => InferredType::Unknown,
                false => read,
            }
        };
        let values: Vec<(u32, Option<InferredType>)> = group
            .iter()
            .map(|&k| (k, Some(eng::deferred_body(k).map_or(InferredType::Unknown, read_top))))
            .collect();
        (values, read_top(t.clone()))
    }

    /// Close the group of frame `name` at the top, and answer its body so read.
    fn bail_group(&mut self, name: u32, t: &InferredType, closing: &Closing) -> InferredType {
        let (values, top) = self.group_at_top(name, t, closing.order);
        self.solved(values, closing);
        top
    }

    /// Fill the cases of each call and member read in the system of frame
    /// `name`: it is dispatched on each receiver its base can be
    /// (`engine::Dispatched`), closed under what the calls answer.
    /// `Err` with the reason where a case can't be had. A dispatch may close
    /// a name `body` holds, so `body` comes back read through what has.
    fn fill_sends(&mut self, reg: &ReducerRegistry, bag: &WitnessBag, name: u32, body: &mut InferredType, q: &ReducerQuery) -> Result<(), SendGap> {
        use super::solver::engine as eng;
        // Open while its calls are filled, whoever fills them: a round call
        // one of them comes to waits for this system to be solved.
        let opened = !eng::frame_open(name);
        if opened {
            eng::frame_opens(name);
        }
        let filled = self.fill_sends_of(reg, bag, name, body, q);
        if opened {
            eng::frame_closes(name);
        }
        self.settle_body(body, q);
        filled
    }

    /// `body`, the body of a frame in hand, read through what has closed.
    fn settle_body(&self, body: &mut InferredType, q: &ReducerQuery) {
        if !self.settled.is_empty() {
            *body = self.settle_system(std::mem::replace(body, InferredType::Unknown), q);
        }
    }

    fn fill_sends_of(&mut self, reg: &ReducerRegistry, bag: &WitnessBag, name: u32, body: &mut InferredType, q: &ReducerQuery) -> Result<(), SendGap> {
        use super::solver::engine as eng;
        const CLASS_CAP: usize = 64;
        let waited_for = eng::waited_for_by(name);
        let waits = |t: &_| eng::reached_until(t, &Default::default(), &waited_for).is_none();
        // A system that waits for another's name is not solved here. Where
        // the name is a frame's open above (an earlier fill met a case that
        // answers through it, and filed it), that frame's system takes these
        // calls, and fills them as it stands then. Where it is free, a reader
        // of the stored system fills them with its own index, and no case
        // found here is kept (`StoredOp::Send`). Filling them now, once for
        // each frame that asks, changes nothing.
        if waits(body) {
            return Err(SendGap::Open);
        }
        let mut filling = Filling::of(body);
        let mut held = by_value::HeldBack::default();
        // A case names a receiver only for the calls whose receiver its
        // answer reaches: each call's receivers are read afresh, as the
        // cases filled so far stand, until no call has one left to fill.
        // The system is read afresh with them: a dispatch sets frames aside
        // that hold names of it, whatever it answers, and the solve takes
        // them in with every call they make. One solved with no case would
        // read a call on a known class as nothing.
        loop {
            // Read over the cases in hand: one still to be filed may hold a
            // name that takes its call out of the system.
            let cut = std::mem::take(&mut filling.cut);
            if cut {
                self.file_cases(&mut filling, true, q);
            }
            let system = eng::system(name, body);
            if cut {
                filling.keep_only(&system);
            }
            let mut grew = filling.take_in(system, bag)?;
            let mut next = 0;
            while next < filling.sends.len() {
                let i = next;
                next += 1;
                if filling.moved {
                    // Only a dispatch can settle a name, or file an equation
                    // over one that has settled.
                    self.settle_body(body, q);
                    filling.moved = false;
                }
                let (many, receivers) = filling.look(i, name, body);
                if many > CLASS_CAP {
                    return Err(SendGap::Why("send_classes"));
                }
                // An object that may be of any class below its own is asked
                // first: what it answers stands for each class it covers.
                let mut todo: Vec<_> = receivers.iter().filter(|(k, _)| !filling.sends[i].cases.contains_key(k)).map(|(k, r)| (k.clone(), r.clone())).collect();
                todo.sort_by_key(|(_, r)| or_below(r).is_none());
                for (key, receiver) in todo {
                    let send = &filling.sends[i];
                    let asked = match &send.op {
                        eng::AuxOp::Send(call) => reg.asked_on(bag, q, &call.callee, receiver.class_name()).map(|att| (att, receiver_key(&self_receiver(Some(receiver.clone()), q.context)))),
                        _ => None,
                    };
                    let round = self.dispatches.round_of(send.name, &send.op, &key, asked.as_ref());
                    // One that comes back round is answered by a round call,
                    // which every such call's arguments join.
                    if round.is_none() && held.waits_for_value(send.name, &send.op, &key) {
                        // What another fill filed answers for what it had
                        // passed so far.
                        let filed = send.filed.contains_key(&key);
                        filling.hold(i);
                        held.take(filling.sends[i].name, key.clone(), receiver.clone());
                        if !filed {
                            continue;
                        }
                    }
                    grew = true;
                    if let Some(answer) = filling.answered_for(i, &receiver, &receivers, class_order(q)) {
                        filling.fill(i, key, answer);
                        continue;
                    }
                    let send = &mut filling.sends[i];
                    let made = self.dispatches.enter(MetUnder::Call { call: send.name, on: key.clone() });
                    // The call has no answer yet: a system its dispatch meets
                    // that comes back round to it is this one's to solve.
                    eng::frame_opens(send.name);
                    let asks = filling.fill.asks();
                    let ret = match (send.filed.remove(&key), &send.op) {
                        (Some(ret), _) => self.settled_case(ret, q),
                        (None, eng::AuxOp::Send(call)) => match round {
                            Some(Round::To(outer)) => self.dispatch_round(reg, bag, q, name, outer, send.name, &key, receiver, call).answer(),
                            Some(Round::ReadOtherwise) | None => self.ask_method(reg, bag, q, name, call, receiver, call.args.clone()).answer(),
                        },
                        (None, eng::AuxOp::Member(read)) => reg.read_step(bag, q, self, receiver, &read.step),
                        (None, eng::AuxOp::Blessed(of)) => Some(reg.object_made(q, receiver, of.made.clone())),
                        (None, eng::AuxOp::Extend { .. } | eng::AuxOp::Project(_) | eng::AuxOp::Reference { .. } | eng::AuxOp::Ask(_) | eng::AuxOp::Relay { .. } | eng::AuxOp::Opened { .. } | eng::AuxOp::When { .. } | eng::AuxOp::Settled(_)) => None,
                    };
                    drop(asks);
                    eng::frame_closes(send.name);
                    self.dispatches.leave(made);
                    filling.moved = true;
                    // The unknowns set aside for a case are of this system.
                    // Those already in it wait for no other's name.
                    let Some(reached) = ret.as_ref().map_or(Some(Vec::new()), |t| eng::reached_until(t, &filling.inside, &waited_for)) else {
                        // The case is one of the call's terms as it stands:
                        // its equation then holds the name waited for, and
                        // the call (and all that reads it) goes with that
                        // name's system. Dropped, nothing would tie them to
                        // any system still to be solved.
                        send.cases.insert(key, ret);
                        send.unfiled = true;
                        self.file_cases(&mut filling, true, q);
                        if waits(body) {
                            return Err(SendGap::Open);
                        }
                        // The body doesn't read the call, so its value turns
                        // on neither: the rest is this system still.
                        next = filling.leave_out(i, next);
                        break;
                    };
                    filling.take_in(reached, bag)?;
                    let ret = ret
                        // A name of this system in an answer is one of its
                        // equations; a name closed or of another query reads
                        // the top.
                        .map(|t| {
                            let foreign = |n: &InferredType| match n {
                                InferredType::Pending { pass } if *pass != name && !filling.inside.contains(pass) => Some(InferredType::Unknown),
                                _ => None,
                            };
                            t.rewrite_marked(NodeMark::Pass, class_order(q), &mut |_| None, &mut |n| foreign(n)).unwrap_or(t)
                        });
                    filling.fill(i, key, ret);
                }
            }
            if filling.moved {
                filling.fill.read_again();
            }
            if grew {
                continue;
            }
            match self.ask_by_value(reg, bag, q, name, body, &mut filling, &mut held, &waited_for)? {
                by_value::Asked::More => {}
                by_value::Asked::Nothing => break,
                by_value::Asked::Elsewhere => return Err(SendGap::Open),
            }
        }
        self.file_cases(&mut filling, false, q);
        Ok(())
    }

    /// What `call` answers on `receiver`, passing `args`: the name of the one
    /// entry that question has in the query, which is asked once. The entry's
    /// equation is what the callee answers, set aside under that name: a call
    /// met again, while the callee is still being read or long after, holds
    /// the name, and a circle of methods is one system however many ways
    /// lead round it. Never a value: one read before the circle is solved
    /// lacks what the circle adds to it later.
    #[allow(clippy::too_many_arguments)]
    fn ask_method(&mut self, reg: &ReducerRegistry, bag: &WitnessBag, q: &ReducerQuery, fill: u32, call: &super::solver::engine::SendCall, receiver: InferredType, args: PassedArgs) -> trail::Answered<Option<InferredType>> {
        use super::solver::engine as eng;
        let asking = Asking {
            bag: bag.id(),
            callee: call.callee.clone(),
            site: matches!(call.callee, Callee::Value(_) | Callee::Held { .. }).then_some(call.site),
            receiver: receiver.clone(),
            demand: call.demand,
            passes: call.passes,
            args: args.clone(),
            otherwise: call.otherwise.clone().filter(|_| reg.may_not_overload(bag, q, &call.callee, &receiver)),
        };
        let lives = |n: &u32| self.settled.contains_key(n) || eng::is_deferred(*n) || eng::is_aux(*n) || eng::frame_open(*n);
        match self.entries.get_mut(&asking) {
            Some(Entry::Nothing) => {
                return trail::asks(&call.callee, receiver.class_name()).gives(None);
            }
            Some(Entry::Asked { name, met }) if eng::frame_open(*name) => {
                crate::util::ghost_stats::count("entry.met");
                *met = true;
                return trail::asks(&call.callee, receiver.class_name()).gives(Some(InferredType::pending(*name)));
            }
            Some(Entry::Named(name)) if lives(name) => {
                crate::util::ghost_stats::count("entry.met");
                let name = InferredType::pending(*name);
                return trail::asks(&call.callee, receiver.class_name()).gives(self.settled_case(Some(name), q));
            }
            // The first to ask has the answer as it stands. From the second
            // on it goes by one name.
            Some(Entry::Answered(t)) if t.passes_named().iter().all(lives) => {
                crate::util::ghost_stats::count("entry.met");
                let counted = trail::asks(&call.callee, receiver.class_name());
                let t = t.clone();
                let Some(answer) = self.settled_case(Some(t), q) else { return counted.gives(None) };
                let name = match &answer {
                    InferredType::Pending { pass } => *pass,
                    t if !t.names_a_pass() => return counted.gives(Some(answer)),
                    _ => {
                        let name = self.name_pass();
                        eng::defer_frame(name, answer);
                        eng::waits_for(name, fill);
                        name
                    }
                };
                self.entries.insert(asking, Entry::Named(name));
                return counted.gives(Some(InferredType::pending(name)));
            }
            _ => {}
        }
        crate::util::ghost_stats::count("entry.asked");
        let name = self.name_pass();
        self.entries.insert(asking.clone(), Entry::Asked { name, met: false });
        eng::frame_opens(name);
        let (counted, ret) = reg.dispatch_send(bag, q, self, call, receiver, args, call.passes).reopened();
        eng::frame_closes(name);
        // Whoever met the question while it was asked holds the name. And a
        // call held back may be asked again, and its answers joined: by name
        // that is a name more, not the callee's whole body.
        let met = matches!(self.entries.get(&asking), Some(Entry::Asked { met: true, .. }));
        let named = met || (call.passes_unsolved() && !matches!(ret, Some(InferredType::Pending { .. })));
        if named {
            eng::defer_frame(name, ret.clone().unwrap_or(InferredType::Unknown));
            eng::waits_for(name, fill);
        }
        let (entry, answer) = match ret {
            None => (Entry::Nothing, None),
            Some(_) if named => (Entry::Named(name), Some(InferredType::pending(name))),
            Some(t) => (Entry::Answered(t.clone()), Some(t)),
        };
        self.entries.insert(asking, entry);
        counted.gives(answer)
    }

    /// The round calls that may answer a call `of`, which comes back round to
    /// `outer`.
    fn rounds_for(&self, outer: &RoundTo, of: &RoundSent) -> Vec<(u32, usize)> {
        let of_frame = match outer {
            RoundTo::Frame(Walked { name: Some(name), round: Some(round), .. }) => Some((*name, *round)),
            _ => None,
        };
        of_frame.into_iter().chain(self.rounds_sent.get(of).into_iter().flatten().copied()).collect()
    }

    /// What answers `call` on `key`, which comes back round to `outer`, with
    /// no call sent anew: one that takes in what it passes.
    fn round_taking_in(&mut self, outer: &RoundTo, key: &super::solver::engine::Receiver, call: &super::solver::engine::SendCall, order: &dyn crate::solver::order::TypeOrder) -> Option<TakenIn> {
        use super::solver::engine as eng;
        let by = |name| Some(TakenIn::By(InferredType::pending(name)));
        match outer {
            RoundTo::Call(outer) => {
                if matches!(eng::aux_of(*outer).map(|a| a.op), Some(eng::AuxOp::Send(o)) if takes_in(&o.args, o.whole(), &call.args, call.whole(), order)) {
                    return by(*outer);
                }
            }
            RoundTo::Frame(Walked { name: Some(_), round: Some(_), .. } | Walked { args: None, .. }) => {}
            RoundTo::Frame(Walked { name, args, .. }) => {
                let (with, whole) = args.clone().unwrap_or_else(|| (call.args.clone(), call.whole()));
                if takes_in(&with, whole, &call.args, call.whole(), order) {
                    // A frame that met no name of its own is a value whose
                    // calls are the unknowns: asked again, the memo holds it.
                    return name.map_or(Some(TakenIn::Again(with)), by);
                }
            }
        }
        let asked = self.rounds_for(outer, &(call.callee.clone(), key.clone(), call.demand));
        self.rounds.read(&asked, &call.args, call.whole(), order).map(|(_, name)| TakenIn::By(name))
    }

    /// The case of the call `send` on `receiver`, which comes back round to
    /// the call `outer`: `ReducerRegistry::answer_round`, for a call the
    /// solve of the frame `name` dispatches. One round call serves every such call of a callee
    /// on a receiver while the system it is of is unsolved.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_round(&mut self, reg: &ReducerRegistry, bag: &WitnessBag, q: &ReducerQuery, name: u32, outer: RoundTo, send: u32, key: &super::solver::engine::Receiver, receiver: InferredType, call: &super::solver::engine::SendCall) -> trail::Answered<Option<InferredType>> {
        let order = class_order(q);
        match self.round_taking_in(&outer, key, call, order) {
            // It stands for what the other call gives, which may give another
            // value than this one where no overload runs.
            Some(TakenIn::By(name)) => {
                let given = match call.otherwise.as_ref().filter(|_| reg.may_not_overload(bag, q, &call.callee, &receiver)) {
                    Some(rest) => crate::model::file_analysis::join(&name, rest, order),
                    None => name,
                };
                return trail::asks(&call.callee, receiver.class_name()).gives(self.settled_case(Some(given), q));
            }
            Some(TakenIn::Again(with)) => return reg.dispatch_send(bag, q, self, call, receiver, with, call.passes),
            None => {}
        }
        let of = (call.callee.clone(), key.clone(), call.demand);
        let asked = self.rounds_for(&outer, &of);
        crate::util::ghost_stats::count("args.round_call.sent");
        let (passed, whole) = self.rounds.widened(&asked, call.args.clone(), call.whole(), order);
        let passes = match whole == call.whole() && passed.len() == call.args.len() {
            true => call.passes,
            false => ArgCount::of_call(passed.places(), whole),
        };
        let held = self.round_call(&passed, whole, receiver.class_name().is_none(), name);
        self.rounds_sent.entry(of).or_default().push((send, self.rounds.0.len() - 1));
        reg.dispatch_send(bag, q, self, call, receiver, held, passes)
    }

    /// File the cases `fill_sends` gathered on their calls. `stopped` short,
    /// it says nothing of the receivers it did not reach: what was filed for
    /// them before stands. A later dispatch may have closed a name an earlier
    /// case held (its system solved or given up while this one filled): each
    /// case is read through what has settled, as `close_live` read the
    /// equations already filed.
    fn file_cases(&self, filling: &mut Filling, stopped: bool, q: &ReducerQuery) {
        for send in &mut filling.sends {
            if !stopped && !send.filed.is_empty() {
                send.filed.clear();
                send.unfiled = true;
            }
            if std::mem::take(&mut send.unfiled) {
                let cases = send.cases.iter().chain(&send.filed).map(|(key, t)| (key.clone(), self.settled_case(t.clone(), q))).collect();
                super::solver::engine::set_send_cases(send.name, cases);
            }
        }
    }

    /// A case's answer read through what has settled since it was given.
    fn settled_case(&self, t: Option<InferredType>, q: &ReducerQuery) -> Option<InferredType> {
        match self.read_settled(ReducedValue::Type(t?), q) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::None | ReducedValue::Effects(_) => None,
        }
    }

    /// Close the pass `name` over `result`, the answer of the frame it
    /// names, and over every remembered answer that holds it: each hold is
    /// the frame's value, which the frame now has.
    fn close_pass(&mut self, bag: &WitnessBag, name: u32, result: ReducedValue, q: &ReducerQuery) -> ReducedValue {
        let body = match &result {
            ReducedValue::Effects(_) => return result,
            ReducedValue::Type(_) | ReducedValue::None => FrameBody::of(&result, name),
        };
        self.close_pass_over(name, body, &Closing::of(q), self.name_of(name).or_else(|| recursion_name(bag, q))).map_or_else(|| no_answer(q), ReducedValue::Type)
    }

    /// The frame `name` closes, its value what `close` makes of it. Its
    /// close may be all a system set aside was held open by: a call that
    /// came back round to this frame waits for it (`engine::waits_for`),
    /// whether or not the frame's value turned out to hold the call. Such a
    /// system is no later question's, so it is solved here, and the value
    /// read through it. `None`: the value is nothing.
    fn close_named(&mut self, name: u32, closing: &Closing, close: impl FnOnce(&mut Self) -> Option<ReducedValue>) -> Option<ReducedValue> {
        super::solver::engine::frame_closes(name);
        self.end_rounds(name);
        let value = close(self);
        self.close_from(CloseStep::SetAside, closing);
        self.value_settled(value?, closing.order)
    }

    /// `result` with each unknown it names that a system has settled read
    /// as its value: an answer in hand when its system was solved elsewhere
    /// (an outer head's solve settles the nested frames deferred into it).
    fn read_settled(&self, result: ReducedValue, q: &ReducerQuery) -> ReducedValue {
        self.value_settled(result, class_order(q)).unwrap_or_else(|| no_answer(q))
    }

    /// `t`, held while other questions were asked, with each name it holds
    /// that was settled since read as its value: a write or a join on it is
    /// of what it names, and nothing solves a name that is closed.
    fn settle_in_hand(&self, t: &mut InferredType, order: &dyn crate::model::file_analysis::TypeOrder) {
        if self.settled.is_empty() || !t.names_a_pass() {
            return;
        }
        let held = std::mem::replace(t, InferredType::Unknown);
        if let Some(ReducedValue::Type(read)) = self.value_settled(ReducedValue::Type(held), order) {
            *t = read;
        }
    }

    /// `read_settled`, `None` where the value read is nothing.
    fn value_settled(&self, result: ReducedValue, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<ReducedValue> {
        let ReducedValue::Type(t) = &result else { return Some(result) };
        // Nothing settled yet: no walk of the answer can find one.
        if self.settled.is_empty() {
            return Some(result);
        }
        let named: Vec<(u32, Option<InferredType>)> =
            t.passes_named().into_iter().filter_map(|p| self.settled.get(&p).map(|v| (p, v.clone()))).collect();
        if named.is_empty() {
            return Some(result);
        }
        let naming = crate::model::file_analysis::Naming { answer: None, holders: vec![None] };
        crate::model::file_analysis::close_passes(&named, &[t], &naming, order).pop().flatten().map(ReducedValue::Type)
    }

    /// The body `t` of a frame and every equation set aside read through
    /// what has settled. A value in hand (a slot's base, a write's
    /// object) is put into an equation after another chase may have solved
    /// the system its name was of, and no solve can take a name that is
    /// closed. Read here, once, for whoever filed the equation.
    fn settle_system(&self, t: InferredType, q: &ReducerQuery) -> InferredType {
        let mut t = t;
        // A settled value may itself name what settled later.
        loop {
            let late: Vec<(u32, Option<InferredType>)> =
                super::solver::engine::take_late_closed().into_iter().filter_map(|p| self.settled.get(&p).map(|v| (p, v.clone()))).collect();
            if late.is_empty() && !t.passes_named().iter().any(|p| self.settled.contains_key(p)) {
                return t;
            }
            close_live(&late, class_order(q));
            t = match self.read_settled(ReducedValue::Type(t), q) {
                ReducedValue::Type(t) => t,
                ReducedValue::None | ReducedValue::Effects(_) => least(),
            };
        }
    }

    /// The unknowns a system solved, closed over every equation and
    /// remembered answer still holding them.
    fn solved(&mut self, values: Vec<(u32, Option<InferredType>)>, closing: &Closing) {
        self.close_from(CloseStep::solved(values), closing);
    }

    /// Close the solved aux unknowns `auxes` over every remembered answer
    /// that holds any of them, reading each such answer once, and solve each
    /// set-aside system that closing them left closed.
    fn close_aux_over(&mut self, auxes: Vec<(u32, Option<InferredType>)>, closing: &Closing) {
        self.close_from(CloseStep::Names(auxes), closing);
    }

    /// Take `first` and everything it leaves to do, until nothing is left.
    /// A system closed by a batch is closed whole, its own holders read,
    /// before that batch's holders are.
    fn close_from(&mut self, first: CloseStep, closing: &Closing) {
        let mut left = vec![first];
        while let Some(step) = left.pop() {
            match step {
                CloseStep::Names(auxes) if auxes.is_empty() => {}
                CloseStep::Names(auxes) => {
                    // A name is closed once, by the system that solved it: a name still
                    // set aside for an outer system has no value yet, and closing it
                    // (over itself, the least value) reads it as nothing in every answer
                    // holding it. A value may still hold other live names: its holders
                    // are filed under them (`settle_holders`), so a hold stays a hold.
                    if cfg!(any(test, debug_assertions)) {
                        for (k, _) in &auxes {
                            assert!(!super::solver::engine::is_deferred(*k), "closed name {k} is set aside for an outer system");
                        }
                    }
                    self.names_closed(&auxes, closing.order);
                    left.push(CloseStep::Holders(auxes));
                    left.push(CloseStep::SetAside);
                }
                CloseStep::SetAside => self.close_next_set_aside(closing, &mut left),
                CloseStep::LeftOver(k, top) => {
                    if super::solver::engine::is_deferred(k) {
                        left.push(CloseStep::solved(vec![(k, Some(top))]));
                    }
                }
                CloseStep::Holders(auxes) => self.close_holders(&auxes, closing),
            }
        }
    }

    /// Close the solved unknowns `auxes` over every remembered answer that
    /// holds any of them.
    fn close_holders(&mut self, auxes: &[(u32, Option<InferredType>)], closing: &Closing) {
        let names: Vec<u32> = auxes.iter().map(|(k, _)| *k).collect();
        let mut holders: Vec<u32> = names.iter().flat_map(|k| self.holders.remove(k).unwrap_or_default()).collect();
        holders.sort_unstable();
        holders.dedup();
        let mut held: Vec<(u32, std::sync::Arc<ReducedValue>)> = Vec::new();
        for &id in &holders {
            if let Some(value) = self.holder_value(id).filter(|v| matches!(&***v, ReducedValue::Type(t) if t.passes_named().iter().any(|p| names.contains(p)))) {
                held.push((id, std::sync::Arc::clone(value)));
            }
        }
        if held.is_empty() {
            return;
        }
        let values: Vec<&InferredType> = held
            .iter()
            .filter_map(|(_, v)| match &**v {
                ReducedValue::Type(t) => Some(t),
                ReducedValue::Effects(_) | ReducedValue::None => None,
            })
            .collect();
        let naming = crate::model::file_analysis::Naming {
            answer: None,
            holders: held.iter().map(|&(id, _)| self.holder_names[id as usize].clone()).collect(),
        };
        // Nothing left of a term is the least value (`close_pass_over`).
        let now = crate::model::file_analysis::close_passes(auxes, &values, &naming, closing.order).into_iter().map(|t| t.unwrap_or_else(least)).collect();
        // what the bodies still hold from outside the batch (a name of the
        // batch is closed with it)
        let outer: Vec<u32> = auxes.iter().filter_map(|(_, b)| b.as_ref()).flat_map(InferredType::passes_named).filter(|p| !names.contains(p)).collect();
        self.settle_holders(&held, now, closing, &outer);
    }

    /// Solve an unknown set aside (a deferred frame, an aux) whose system,
    /// once the names just closed were read into it, holds nothing outside
    /// it: the system closes as one, by the solver; a system it can't take
    /// is given up as one (`group_at_top`). What that leaves to do, the next
    /// such unknown included, goes on `left`.
    fn close_next_set_aside(&mut self, closing: &Closing, left: &mut Vec<CloseStep>) {
        use super::solver::engine as eng;
        if let Some((k, body, inside)) = eng::set_aside_closed() {
            left.push(CloseStep::SetAside);
            let names = |n: u32| self.goes_by(n);
            let mut system = inside.clone();
            if body.is_some() {
                system.insert(0, k);
            }
            // A call with a receiver it has no case for would be dispatched
            // first; here no query is open to dispatch it in.
            let solved = eng::sends_filled(&system).then(|| eng::solve_set_aside(&system, closing.order, &names).ok()).flatten();
            match solved {
                Some(mut values) => {
                    // a frame naming only itself is its μ, as every recursion is spelled
                    let mu_of = |n: u32, v: &InferredType| !eng::is_aux(n) && !v.passes_named().is_empty() && v.passes_named().iter().all(|p| *p == n);
                    let is_mu: Vec<bool> = values.iter().map(|(n, v)| v.as_ref().is_some_and(|v| mu_of(*n, v))).collect();
                    for ((n, v), _) in values.iter_mut().zip(&is_mu).filter(|(_, mu)| **mu) {
                        let naming = crate::model::file_analysis::Naming { answer: self.name_of(*n), holders: Vec::new() };
                        if let Some(mu) = crate::model::file_analysis::close_pass(*n, v.as_ref(), &[], &naming, closing.order).value {
                            *v = Some(mu);
                        }
                    }
                    canonical_all(
                        values.iter_mut().zip(&is_mu).filter(|((n, _), mu)| !**mu && !eng::is_aux(*n)).filter_map(|((_, v), _)| v.as_mut()),
                        closing.order,
                    );
                    self.solver_closed.extend(values.iter().filter(|(_, v)| v.is_some()).map(|(k, _)| *k));
                    left.push(CloseStep::solved(values));
                }
                None => {
                    let t = body.unwrap_or_else(|| InferredType::pending(k));
                    let (values, top) = self.group_at_top(k, &t, closing.order);
                    left.push(CloseStep::LeftOver(k, top));
                    left.push(CloseStep::solved(values));
                }
            }
        }
    }

    /// `closed` have values: every live equation reads them, and so does any
    /// value in hand that names one (`settled`).
    fn names_closed(&mut self, closed: &[(u32, Option<InferredType>)], order: &dyn crate::model::file_analysis::TypeOrder) {
        // A value naming its own name, once that is closed, reads as itself
        // for ever (`settle_system`).
        if cfg!(any(test, debug_assertions)) {
            for (k, v) in closed {
                assert!(!v.as_ref().is_some_and(|v| v.passes_named().contains(k)), "name {k} closed over a value still naming it: {v:?}");
            }
        }
        self.settled.extend(closed.iter().cloned());
        super::solver::engine::have_values(closed.iter().map(|(k, _)| *k));
        close_live(closed, order);
    }

    fn close_pass_over(
        &mut self,
        name: u32,
        body: FrameBody,
        closing: &Closing,
        answer: Option<crate::model::file_analysis::DefName>,
    ) -> Option<InferredType> {
        let (body, untold) = match body {
            FrameBody::Value(t) => (Some(t), false),
            FrameBody::Least => (Some(least()), false),
            FrameBody::Untold => (Some(InferredType::Unknown), true),
        };
        let mut holders = self.holders.remove(&name).unwrap_or_default();
        if untold {
            // What "no answer" makes of each holder is its own reader's rule
            // (an arm of a join counts it as the top, a silent write lets the
            // value before it stand), and none of them met it: each took the
            // name for a value. They are asked again, now that it is known.
            self.forget_holders(&holders);
            self.names_closed(&[(name, body)], closing.order);
            return None;
        }
        // One answer reaches a pass's list more than once: when it is
        // remembered, and again from each inner pass it held that closed
        // into a value naming this one. Nested cycles (a global read in
        // every sub that writes it) pass every holder outward at each
        // level, so without this each close walks the whole history.
        holders.sort_unstable();
        holders.dedup();
        let mut held: Vec<(u32, std::sync::Arc<ReducedValue>)> = Vec::new();
        for &id in &holders {
            if let Some(value) = self.holder_value(id).filter(|v| matches!(&***v, ReducedValue::Type(t) if t.passes_named().contains(&name))) {
                held.push((id, std::sync::Arc::clone(value)));
            }
        }
        if held.is_empty() && !body.as_ref().is_some_and(|t| t.passes_named().contains(&name)) {
            self.names_closed(&[(name, body.clone())], closing.order);
            return body;
        }
        let values: Vec<&InferredType> = held
            .iter()
            .filter_map(|(_, v)| match &**v {
                ReducedValue::Type(t) => Some(t),
                ReducedValue::Effects(_) | ReducedValue::None => None,
            })
            .collect();
        let naming = crate::model::file_analysis::Naming {
            answer,
            holders: held.iter().map(|&(id, _)| self.holder_names[id as usize].clone()).collect(),
        };
        let closed = crate::model::file_analysis::close_pass(name, body.as_ref(), &values, &naming, closing.order);
        self.names_closed(&[(name, closed.value.clone())], closing.order);
        // The value may itself hold a pass open above this one, and then so
        // does each holder now.
        let outer = closed.value.as_ref().map(InferredType::passes_named).unwrap_or_default();
        // A term that reads as nothing once the name closes is the least
        // value, never "no answer", which a reader takes for the top.
        let least_if_none = |t: Option<InferredType>| t.unwrap_or_else(least);
        self.settle_holders(&held, closed.holders.into_iter().map(least_if_none).collect(), closing, &outer);
        Some(least_if_none(closed.value))
    }

    /// The remembered answers `ids` leave their memos.
    fn forget_holders(&mut self, ids: &[u32]) {
        for &id in ids {
            match &self.holder_table[id as usize] {
                Holder::Answer(key) => drop(self.memo.remove(key)),
                Holder::FanOut(key) => drop(self.fan_out_memo.remove(key)),
                Holder::Candidate(i) => drop(self.unsettled_candidates[*i].take()),
            }
        }
    }

    fn holder_value(&self, id: u32) -> Option<&std::sync::Arc<ReducedValue>> {
        match &self.holder_table[id as usize] {
            Holder::Answer(key) => self.memo.get(key).map(|(v, _, _, _)| v),
            Holder::FanOut(key) => self.fan_out_memo.get(key).map(|(v, _, _)| v),
            Holder::Candidate(i) => self.unsettled_candidates[*i].as_ref().map(|c| &c.value),
        }
    }

    /// Store each holder's closed value, and file it under the passes it
    /// still holds.
    fn settle_holders(&mut self, held: &[(u32, std::sync::Arc<ReducedValue>)], now: Vec<InferredType>, closing: &Closing, outer: &[u32]) {
        for (&(id, _), now) in held.iter().zip(now) {
            let now = std::sync::Arc::new(ReducedValue::Type(now));
            match &self.holder_table[id as usize] {
                Holder::Answer(key) => {
                    if let Some(entry) = self.memo.get_mut(key) {
                        entry.0 = now;
                    }
                }
                Holder::FanOut(key) => {
                    if let Some(entry) = self.fan_out_memo.get_mut(key) {
                        entry.0 = now;
                    }
                }
                Holder::Candidate(i) => {
                    let settled = !matches!(&*now, ReducedValue::Type(t) if t.names_a_pass());
                    match (settled, self.unsettled_candidates[*i].take()) {
                        (true, Some(c)) => {
                            if let Some(idx) = closing.index {
                                if let Some(began) = self.began {
                                    super::session::remember_candidate_verdict(idx, began, &c.path, &c.key, &now, c.keyed, c.effect.clone(), c.paid.clone());
                                }
                                remember_sweep(idx, &c.path, &c.key, &now, c.keyed, c.paid);
                            }
                        }
                        (false, Some(c)) => self.unsettled_candidates[*i] = Some(UnsettledCandidate { value: now, ..c }),
                        (_, None) => {}
                    }
                }
            }
            for &pass in outer {
                self.holders.entry(pass).or_default().push(id);
            }
        }
    }

    /// `t` as an asker outside the query hears it.
    ///
    /// An answer leaving the query names no pass: each pass closes over
    /// every hold of its name before its frame answers. Checked where a
    /// build is checked (debug, tests) and counted where one is measured.
    pub(super) fn leaving(&self, t: InferredType) -> InferredType {
        let checked = cfg!(any(debug_assertions, test));
        if self.passes_named > 0 && (checked || crate::util::ghost_stats::enabled()) && t.names_a_pass() {
            crate::util::ghost_stats::count("lattice.pass_name_outlived_pass");
            crate::util::ghost_stats::count_for_file("lattice.pass_name_outlived_pass", 1);
            assert!(!checked, "an answer left its query naming a pass: {t:?}");
        }
        // A part's absence is a fact of its own inside the chase, whatever
        // else the part is; an asker outside reads the value.
        match t {
            InferredType::Hopefully(part) => match *part {
                // Missing in every value it is read off: the read is undef.
                InferredType::Never => InferredType::Undef,
                // What may be anything may be missing as much as anything, so
                // the mark says no more beside it.
                open @ (InferredType::Unknown | InferredType::Open(_, Beside::Anything)) => open,
                part => InferredType::hoped(part),
            },
            t => t,
        }
    }

    /// Whether the frame at `at` is open beneath the innermost question asked
    /// for no call.
    fn beneath_afresh(&self, at: u32) -> bool {
        self.asked_afresh.last().is_none_or(|&f| at > f)
    }

    /// The key `q` opens a frame under: `key`, or one beside it where the
    /// frame open under `key` is above the innermost question asked for no
    /// call and was asked with other arguments, all of them known.
    fn path_key(&self, key: &VisitedKey, q: &ReducerQuery) -> VisitedKey {
        let args = q.keyed().args;
        let Some(&at) = self.visited.get(key) else { return key.clone() };
        if self.beneath_afresh(at) || args.round().is_some() || args.of_a_call().is_none() || args.passed_values().being_solved() || self.asked_the_same(at, q) {
            return key.clone();
        }
        let beside = self.beside.get(key).into_iter().flatten().copied().find(|at| self.asked_the_same(*at, q));
        let mut apart = key.clone();
        apart.6 .1 = Some(AskedFor::Beside(beside.unwrap_or(self.path_len)));
        apart
    }

    /// Whether the open frame at `at` was asked with the arguments of `q`.
    fn asked_the_same(&self, at: u32, q: &ReducerQuery) -> bool {
        self.asked_with.get(&at) == q.keyed().args.types_key(true).as_ref()
    }

    /// The open frame that answers `q`, one beside its name's own first.
    fn frame_of(&self, key: &VisitedKey, q: &ReducerQuery) -> Option<u32> {
        let beside = self.beside.get(key).into_iter().flatten().copied().find(|at| self.asked_the_same(*at, q));
        beside.or_else(|| self.visited.get(key).copied())
    }

    fn on_path(&self, key: &VisitedKey) -> bool {
        self.visited.contains_key(key)
    }

    /// A cycle guard returned for the frame at path position `at`.
    fn close_cut_at(&mut self, at: u32) {
        self.low_cut = self.low_cut.min(at);
    }

    /// The frame still open that a walk of the callable of `body` came back to.
    fn came_back_to(&self, body: &VisitedKey) -> Option<u32> {
        let &(at, serial) = self.came_back.get(body)?;
        self.still_open((at, serial)).then_some(at)
    }

    /// Whether the recursion of the frame that opened at `at`, as the
    /// `serial`th, goes on: it is open, or came back to one that does.
    fn goes_on(&self, frame: (u32, u32)) -> bool {
        std::iter::successors(Some(frame), |(_, serial)| self.closed_into.get(serial).copied()).any(|f| self.still_open(f))
    }

    /// Whether the frame that opened at `at`, as the `serial`th, is open.
    fn still_open(&self, (at, serial): (u32, u32)) -> bool {
        at < self.path_len && self.path_frames[at as usize] == serial
    }

    /// Whether `t` is an invocant of `class` or may come to hold one. A body
    /// names no invocant but the object it runs on and those it was passed,
    /// so a frame still open answers one of `class` only where a frame on the
    /// path runs on it. What a round call is passed grows with each call that
    /// comes back to it, so it may be anything.
    fn may_name_invocant(&self, t: &InferredType, class: &str) -> bool {
        use super::solver::engine as eng;
        t.names_invocant_of(class)
            || t.names_a_pass()
                && (self.path_selves.iter().any(|(_, c)| c == class)
                    || eng::reaches(t, &|n| eng::is_free(n) || self.rounds.0.iter().any(|r| r.names.contains(&n)), &|t| t.names_invocant_of(class)))
    }

    /// The effect frame just pushed is the path frame at `pos`.
    fn name_path_frame(&mut self, pos: u32) {
        let serial = self.next_serial;
        self.next_serial += 1;
        self.open_effect().serial = serial;
        let pos = pos as usize;
        if self.path_frames.len() <= pos {
            self.path_frames.resize(pos + 1, 0);
        }
        self.path_frames[pos] = serial;
    }

    /// `q` (`None`: a question that hands no binder on) met the frame at
    /// path position `at` in place of being answered: the open frame's
    /// answer stands on that frame's, and owes what it reads of the binders
    /// `q` was handed unchanged ([`CutRead`]).
    fn owe_cut_at(&mut self, at: u32, q: Option<&ReducerQuery>) {
        let Some(&serial) = self.path_frames.get(at as usize) else { return };
        self.cut_frames.insert(serial);
        let binders = match q {
            Some(q) => {
                let handed = self.passed_into_open(query_id(q), q.passed());
                let pending = q.take_reads().intersect(handed);
                let open = self.open_effect();
                open.effect.reads = open.effect.reads.union(pending);
                handed
            }
            None => super::Binders::NONE,
        };
        let assumed = match q.is_some_and(|q| q.attachment.asks_effects()) {
            true => Assumed::Outright,
            false => Assumed::Nothing,
        };
        self.open_effect().effect.add_cut(CutRead { frame: serial, binders, assumed });
    }

    /// `effect` with every cut it carries paid by the frame it names
    /// (`EffectFrame::absorb_cut`): the form an answer is stored in once
    /// no open frame shapes it.
    fn settled(&self, effect: &std::sync::Arc<ChaseTrace>) -> std::sync::Arc<ChaseTrace> {
        settled_by(&self.closed, effect)
    }

    /// Push a frame: its position, and the mark its subtree restarts from.
    fn enter_frame(&mut self) -> (u32, u32) {
        let pos = self.path_len;
        self.path_len += 1;
        (pos, std::mem::replace(&mut self.low_cut, Taint::CLEAN))
    }

    /// Pop the frame at `pos` and fold its subtree's mark into the enclosing
    /// one. Returns the taint its answer carries: `CLEAN` when every cut
    /// beneath it closed at this frame or deeper, so the answer is what a
    /// fresh query of this frame's key computes (the subtree reached nothing
    /// above it); `PATH` when a cut closed above it; `TRUNCATED` when the
    /// depth cap fired anywhere beneath it, in this state or a nested one.
    /// Also returns the outermost frame a cut beneath it closed at.
    fn leave_frame(&mut self, pos: u32, outer_low: u32, truncations_before: u64) -> (u32, u32) {
        self.path_len -= 1;
        let low = self.low_cut;
        self.low_cut = outer_low.min(low);
        let taint = if low == Taint::TRUNCATED || query_rec_truncations() > truncations_before {
            Taint::TRUNCATED
        } else if low < pos {
            Taint::PATH
        } else {
            Taint::CLEAN
        };
        (taint, low)
    }

    /// A frame has closed whose own answer is whole (`taint` CLEAN, every cut
    /// beneath it closed at it or deeper): each answer remembered beneath it
    /// and cut at it or deeper was computed in the pass that reached its
    /// fixed point, holding its name closed, so it is what a fresh query of
    /// its key computes, and the fold memo shares it. Without this, every
    /// question entering a recursion at another member solves it again.
    /// An answer computed beneath a pass that ended short is left out.
    fn promote_solved(&mut self, taint: u32, mark: usize, closed: &Paid, short: bool, order: &dyn crate::model::file_analysis::TypeOrder) {
        let system_waits = !short && self.system_waits(taint, self.path_len);
        // The frame's position is the cut a whole answer reports at it.
        for mut solved in self.solved_inside.take_closed(self.path_len, mark) {
            let read = solved.effect.cuts.iter().filter(|c| c.assumed == Assumed::OfWalk).map(|c| self.own_answers(c.frame, Some(order)));
            let own = read.fold(Some(true), |own, of| if own == Some(false) || of == Some(false) { Some(false) } else { own.and(of) });
            if own == Some(false) {
                continue;
            }
            // A held answer is a member of a system some read entered
            // elsewhere: once the solver has settled every name it held, its
            // value is that member's least fixed point, the same from any
            // entry, and the next read entering at it is served, not solved
            // again (stress/shapes/curves/shared-writes-*).
            if let Some(key) = &solved.held {
                let ReducedValue::Type(t) = &*solved.value else { continue };
                if !t.passes_named().iter().all(|p| self.solver_closed.contains(p)) {
                    if system_waits {
                        solved.kept = true;
                        self.kept_inside.keep(key.clone(), solved.since, solved.at, solved);
                    }
                    continue;
                }
                let Some((settled, ..)) = self.memo.get(key) else { continue };
                // A right side nobody has read is typed by whoever reads it, on
                // a path of its own: not what this system settled.
                if (solved.kept && matches!(&**settled, ReducedValue::Type(t) if t.holds_lazy())) || owes_a_type(&key.0, settled) {
                    continue;
                }
                solved.value = std::sync::Arc::clone(settled);
                // Its own walk ended at a name; what settled it is the solve
                // of the frame closing here, and its askers pay for that.
                solved.paid = closed.clone();
            }
            if own.is_none() || taint != Taint::CLEAN || matches!(&*solved.value, ReducedValue::Type(t) if t.names_a_pass()) {
                continue;
            }
            crate::util::ghost_stats::count(if solved.held.is_some() { "fold_memo.settled_shared" } else { "fold_memo.solved_shared" });
            // The frames it was cut at have all closed: it reads what they read.
            let effect = self.settled(&solved.effect);
            fold_memo_store(solved.fold_key, &solved.value, &effect, solved.paid);
        }
    }

    /// File an answer cut at the open frame `cut` for when that frame closes
    /// (`promote_solved`); its own frame opened at `since`.
    #[allow(clippy::too_many_arguments)]
    fn file_solved(&mut self, cut: u32, since: usize, paid: Paid, fold_key: Box<FoldPending>, value: &std::sync::Arc<ReducedValue>, effect: &std::sync::Arc<ChaseTrace>, held: Option<PathMemoKey>) {
        let at = self.solved_inside.mark();
        self.solved_inside.file(cut, SolvedInside { paid, fold_key, value: std::sync::Arc::clone(value), effect: std::sync::Arc::clone(effect), held, since, at, kept: false });
    }

    /// A pass round the recurrence at `pos` begins: what the passes before
    /// it computed beneath the frame read a value short of its fixed point.
    fn forget_solved_since(&mut self, pos: u32) {
        if let Some(&mark) = self.solved_marks.get(&pos) {
            self.solved_inside.forget_since(mark);
        }
    }

    /// The frame at `pos` has closed: an answer made on what was assumed of
    /// it while it was open leaves the memo. One that read a walk made for
    /// other calls too stays while what they pass is unsolved, and after that
    /// if the walk gave it its own answer.
    fn forget_assumed(&mut self, pos: u32, order: Option<&dyn crate::model::file_analysis::TypeOrder>) {
        if self.assumed.is_empty() {
            return;
        }
        let closed = self.path_frames[pos as usize];
        let above = pos.checked_sub(1).map(|p| self.path_frames[p as usize]);
        let mut unsolved = super::QuerySet::default();
        for mut by in self.assumed.extract_if(.., |by| by.until >= closed).collect::<Vec<_>>() {
            if by.how == Assumed::OfWalk {
                let own = match unsolved.contains(&by.of) {
                    true => None,
                    false => self.own_answers(by.of, order),
                };
                match (own, above) {
                    (Some(true), _) => continue,
                    (None, Some(above)) => {
                        unsolved.insert(by.of);
                        by.until = above;
                        self.assumed.push(by);
                        continue;
                    }
                    (Some(false), _) | (None, None) => {}
                }
            }
            match by.entry {
                CutEntry::Memo(key) => drop(self.memo.remove(&key)),
                CutEntry::FanOut(key) => drop(self.fan_out_memo.remove(&key)),
                CutEntry::SlotOwners(key) => drop(self.slot_indices.remove(&key)),
            }
        }
    }

    /// The open frame read how a callable above it ends, still being asked.
    fn stands_on_open_ends(&mut self) -> bool {
        let Some((_, above)) = self.ends_so_far.open.split_last() else { return false };
        let above: std::collections::HashSet<u32, super::FixedState> = above.iter().copied().collect();
        self.open_effect().effect.cuts.iter().any(|c| c.assumed == Assumed::Outright && above.contains(&c.frame))
    }

    /// What the open frame read of the frame at `at`, it read as asked with
    /// other arguments than its own.
    fn assume_cut_at(&mut self, at: u32) {
        let Some(&frame) = self.path_frames.get(at as usize) else { return };
        self.open_effect().effect.cuts.iter_mut().filter(|c| c.frame == frame).for_each(|c| c.assumed = Assumed::Outright);
    }

    /// The open frame reads what a walk of the callee gives that was made for
    /// other calls too, cut at the frame at `at`.
    fn reads_walk(&mut self, at: u32, walk: WalkRead) {
        let Some(&frame) = self.path_frames.get(at as usize) else { return };
        for c in self.open_effect().effect.cuts.iter_mut().filter(|c| c.frame == frame) {
            c.assumed = c.assumed.max(Assumed::OfWalk);
        }
        if let WalksRead::Unsolved(read) = self.read_of_walks.entry(frame).or_insert_with(|| WalksRead::Unsolved(Vec::new())) {
            if !read.contains(&walk) {
                read.push(walk);
            }
        }
    }

    /// `reads_walk` of round call `round`, by a call that passes `args`.
    fn reads_round(&mut self, at: u32, round: usize, args: &super::reducers::PassedArgs) {
        self.rounds.0[round].read_with.insert(args.clone());
        self.reads_walk(at, WalkRead::Round(round));
    }

    /// Whether the walks read beneath the frame `of` gave each reader its own
    /// answer; `None` while what the calls pass is unsolved.
    fn own_answers(&mut self, of: u32, order: Option<&dyn crate::model::file_analysis::TypeOrder>) -> Option<bool> {
        let read = match self.read_of_walks.get(&of)? {
            WalksRead::Known(own) => return Some(*own),
            WalksRead::Unsolved(read) => read,
        };
        let order = order?;
        let mut own = Some(true);
        for walk in read {
            match self.own_answer_of(of, walk, order) {
                Some(true) => {}
                Some(false) => {
                    own = Some(false);
                    break;
                }
                None => own = None,
            }
        }
        if let Some(own) = own {
            self.read_of_walks.insert(of, WalksRead::Known(own));
        }
        own
    }

    fn own_answer_of(&self, of: u32, walk: &WalkRead, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<bool> {
        match walk {
            WalkRead::Round(round) => self.stands_for_one(&self.rounds.0[*round], order),
            WalkRead::Frame { walked, passed } => {
                let looked = self.looked_at(&[of]);
                let of_all = |args: &super::reducers::PassedArgs| self.solved_args(args, order).seen_by(looked.at_most);
                let (walked, passed) = (of_all(walked), of_all(passed));
                match walked == passed {
                    _ if walked.being_solved() || passed.being_solved() => None,
                    true => Some(true),
                    false => (walked.seen_by(looked.surely) != passed.seen_by(looked.surely)).then_some(false),
                }
            }
        }
    }

    /// Which arguments the walks in the frames `serials` looked at: what they
    /// give is the answer to any call that passes the same there
    /// (`Solver/JoinWalk.lean`). A walk's looks count from when its frame
    /// opened, whichever pass made them, and with them those of each frame it
    /// came back to at what it was passed.
    fn looked_at(&self, serials: &[u32]) -> LookedAt {
        use super::Binders;
        if serials.is_empty() {
            return LookedAt { surely: Binders::NONE, at_most: Binders::ALL };
        }
        let mut looked = LookedAt { surely: Binders::NONE, at_most: Binders::NONE };
        let mut asked: super::QueryMap<u32, Binders> = Default::default();
        let mut left: Vec<(u32, Binders)> = serials.iter().map(|&s| (s, Binders::ALL)).collect();
        while let Some((serial, of)) = left.pop() {
            let before = asked.entry(serial).or_default();
            let new = of.without(*before);
            *before = before.union(of);
            if new.is_empty() {
                continue;
            }
            match self.closed.get(&serial) {
                None => looked.at_most = looked.at_most.union(new),
                Some(closed) => {
                    let read = closed.reads.intersect(new);
                    looked = LookedAt { surely: looked.surely.union(read), at_most: looked.at_most.union(read) };
                    left.extend(closed.cuts.iter().map(|c| (c.frame, c.binders.intersect(new))));
                }
            }
        }
        looked
    }

    /// `args` as far as they are solved, as the list they are passed in holds
    /// them.
    fn solved_args(&self, args: &super::reducers::PassedArgs, order: &dyn crate::model::file_analysis::TypeOrder) -> super::reducers::PassedArgs {
        let mut args = args.clone();
        args.iter_mut().for_each(|t| self.settle_in_hand(t, order));
        args.stored()
    }

    /// `solved_args`, of the value at `i` alone.
    fn solved_arg(&self, args: &super::reducers::PassedArgs, i: usize, order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
        let mut t = args[i].clone();
        self.settle_in_hand(&mut t, order);
        args.stored_at(i, t)
    }

    /// Whether what `round` gives is what each call that read it gets by itself:
    /// at each place it looked at they all pass what it was walked for, or one
    /// of them passes anything (`gives_own`).
    // TODO(alike-by-its-own-answer): two that come out alike only by what this
    // very walk gave are not each given their own (`Solver/JoinWalk.lean`:
    // `$u = f($u)` beside `f(1)`), and pass for it here. No file is known to
    // show it.
    fn stands_for_one(&self, round: &RoundCall, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<bool> {
        let line_up = round.read_with.iter().all(|args| round.lines_up(args, round.whole));
        let alike = |i: usize, walked: &InferredType| {
            let mut own = Some(true);
            for args in &round.read_with {
                let passed = self.solved_arg(args, i, order);
                match passed.names_a_pass() || passed.holds_lazy() {
                    _ if passed == *walked => {}
                    true => own = None,
                    false => return Some(false),
                }
            }
            own
        };
        self.gives_own(round, line_up, &alike, order)
    }

    /// Whether `round`, which has closed, gives a call that passes `args` what
    /// it gets by itself.
    fn answers_for(&self, round: &RoundCall, args: &super::reducers::PassedArgs, order: &dyn crate::model::file_analysis::TypeOrder) -> bool {
        self.gives_own(round, round.lines_up(args, round.whole), &|i, walked| Some(self.solved_arg(args, i, order) == *walked), order) == Some(true)
    }

    /// Whether what `round` gives is the answer to calls that pass values in
    /// the same places (`line_up`) and are `alike` it at each, handed with what
    /// it was walked for there. One it did not look at tells no call from
    /// another, nor does one where a call it stands for passes anything: the
    /// body makes those calls whichever of them it is walked for, so each meets
    /// the one that passes anything, and what that one gives takes in the rest.
    /// Not so in the place of the object a body runs on, which reads as its
    /// class where nothing is known of it (`make("Kid")` beside `make($any)`).
    fn gives_own(&self, round: &RoundCall, line_up: bool, alike: &dyn Fn(usize, &InferredType) -> Option<bool>, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<bool> {
        if !round.whole {
            return Some(false);
        }
        let anything = |i: usize, walked: &InferredType| matches!(walked.without_hope(), InferredType::Unknown) && !(i == 0 && round.plain);
        let walked = (0..round.passed.len()).map(|i| (i, self.solved_arg(&round.passed, i, order)));
        let mut walked: Vec<(usize, InferredType)> = walked.filter(|(i, walked)| !anything(*i, walked)).collect();
        if walked.is_empty() {
            return Some(true);
        }
        if !line_up {
            return Some(false);
        }
        let looked = self.looked_at(&round.walked_in);
        walked.retain(|(i, _)| looked.at_most.contains(super::Binders::arg(*i)));
        // What it was walked for may still grow, and what it looked at come
        // out as less.
        if walked.iter().any(|(_, t)| t.names_a_pass() || t.holds_lazy()) {
            return None;
        }
        let mut own = Some(true);
        for (i, walked) in walked {
            match alike(i, &walked) {
                Some(true) => {}
                Some(false) if looked.surely.contains(super::Binders::arg(i)) => return Some(false),
                _ => own = None,
            }
        }
        own
    }

    /// The round calls of the question `asked` that may answer a call passing
    /// `args`, by their place among those met. Each was walked for what its
    /// recursion passes: that recursion's calls read it, and while the circle
    /// it is part of goes on so does one whose arguments are unsolved. Any
    /// other call reads it only where it was walked for what that call passes.
    fn rounds_met_for(&self, asked: &VisitedKey, args: &super::reducers::PassedArgs, whole: bool, order: &dyn crate::model::file_analysis::TypeOrder) -> Vec<(u32, usize)> {
        let met = self.rounds_met.get(asked).map_or(&[][..], |met| met);
        let solving = args.being_solved();
        let answers = |met: &RoundMet| {
            self.still_open(met.of)
                || (solving && self.goes_on(met.of))
                || (whole
                    && self.answers_for(&self.rounds.0[met.round], args, order)
                    && met.effect.cuts.iter().all(|c| c.assumed != Assumed::Outright))
        };
        met.iter().enumerate().filter(|(_, met)| answers(met)).map(|(i, met)| (i as u32, met.round)).collect()
    }

    /// What the open frame read of the frames it was cut at, it read by
    /// guessing: a name it could not look into stood for anything.
    fn assume_open_cuts(&mut self) {
        for c in &mut self.open_effect().effect.cuts {
            c.assumed = Assumed::Outright;
        }
    }

    /// A state for a query asked when the index stood at `began`.
    pub(super) fn new(began: Option<super::session::AsOf>) -> Self {
        let budget = crate::util::query_budget::enter();
        QueryState {
            began,
            solver_scope: super::solver::engine::Scope::enter(),
            gave_up: false,
            budget,
            dispatches: Default::default(),
            trail: Default::default(),
            meter_root: crate::util::query_budget::outermost(),
            whole_query: false,
            visited: Default::default(),
            fan_outs: Default::default(),
            fan_out_args: Default::default(),
            fan_out_memo: Default::default(),
            slot_indices: Default::default(),
            asked_bag: None,
            lazy_files: Default::default(),
            memo: Default::default(),
            memo_by_reads: Default::default(),
            earlier: Default::default(),
            write_folds: Default::default(),
            earlier_write_folds: Default::default(),
            earlier_by_reads: Default::default(),
            path_len: ROOT,
            low_cut: Taint::CLEAN,
            effects: vec![EffectFrame::new(0, super::Binders::NONE)],
            open_joins: Vec::new(),
            open_heads: 0,
            sides_open: Default::default(),
            recurs_at: Default::default(),
            frame_names: Default::default(),
            set_aside: None,
            entered_with: Default::default(),
            rounds: Rounds::default(),
            round_named: Default::default(),
            rounds_open: Default::default(),
            bodies_open: Default::default(),
            came_back: Default::default(),
            closed_into: Default::default(),
            asked_afresh: Default::default(),
            asked_with: Default::default(),
            beside: Default::default(),
            rounds_met: Default::default(),
            rounds_sent: Default::default(),
            beneath: Vec::new(),
            unknown_names: Default::default(),
            forced: Default::default(),
            passes_named: 0,
            holders: Default::default(),
            settled: Default::default(),
            asked_for: Default::default(),
            entries: Default::default(),
            holder_table: Vec::new(),
            holder_names: Vec::new(),
            holder_ids: Default::default(),
            unsettled_candidates: Vec::new(),
            assumed: Vec::new(),
            read_of_walks: Default::default(),
            ends_so_far: EndsSoFar::default(),
            solved_inside: FiledByCut::default(),
            kept_inside: Default::default(),
            solver_closed: Default::default(),
            solved_marks: Default::default(),
            short: false,
            short_keys: Default::default(),
            cut_at: Default::default(),
            ends_path: Default::default(),
            path_frames: Vec::new(),
            path_selves: Vec::new(),
            next_serial: 1,
            cut_frames: Default::default(),
            closed: Default::default(),
        }
    }

    /// The session refused this walk a cross-file consult: what it answers
    /// is short of a fresh walk's, and every answer that reads it is too.
    fn refuse_consult(&mut self) {
        crate::util::ghost_stats::count("session.refused_walk");
        self.open_effect().effect.refused = true;
    }

    /// `f`, and whether anything beneath it was refused a consult. Inside it
    /// the open effect's `refused` is `f`'s alone.
    fn noting_refusal<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> (R, bool) {
        let before = std::mem::take(&mut self.open_effect().effect.refused);
        let r = f(self);
        let refused = &mut self.open_effect().effect.refused;
        let short = *refused;
        *refused |= before;
        (r, short)
    }

    /// The first of `among` that answers `ask`. One that answers nothing
    /// after a refused consult ends the search: it may hold the answer, and
    /// the next would speak in its place.
    fn first_answering<T, R>(&mut self, among: impl IntoIterator<Item = T>, mut ask: impl FnMut(&mut Self, T) -> Option<R>) -> Option<R> {
        for one in among {
            let (answer, short) = self.noting_refusal(|state| ask(state, one));
            if answer.is_some() || short {
                return answer;
            }
        }
        None
    }

    /// Settle what `q`'s own frame read of an invocant no caller supplied
    /// (`Binders::INVOCANT`), now its answer is in hand: an answer that
    /// names that invocant reads it by name, and one made from it without
    /// naming it read the receiver.
    fn settle_invocant_read(&mut self, q: &ReducerQuery, result: &ReducedValue) {
        use super::Binders;
        let names_it = matches!(result, ReducedValue::Type(t) if t.names_invocant());
        let pending = q.take_reads();
        let open = self.open_effect();
        let mut reads = open.effect.reads.union(pending);
        if names_it && q.keyed().receiver.is_none() {
            reads = reads.union(Binders::INVOCANT);
        } else if !names_it && reads.contains(Binders::INVOCANT) {
            reads = reads.without(Binders::INVOCANT).union(Binders::RECEIVER);
        }
        open.effect.reads = reads;
    }

    /// A call dispatched on an invocant no caller supplied.
    fn went_through_invocant(&mut self) {
        self.open_effect().effect.through_invocant = true;
    }

    fn open_effect(&mut self) -> &mut EffectFrame {
        self.effects.last_mut().expect("the query's own effect frame is never popped")
    }

    /// Open the effect of a frame about to compute its subtree. A frame asking
    /// the same question as the one open (a fan-out, a cross-bag re-ask)
    /// shares its binders, so the reads made so far are settled on the open
    /// frame first and the new one collects only its own. A frame with no
    /// question of its own (`None`: a fan-out over names) hands nothing up.
    fn push_effect(&mut self, q: Option<&ReducerQuery>) {
        let (id, passed) = q.map_or((0, super::Binders::NONE), |q| (query_id(q), q.passed()));
        if let Some(q) = q.filter(|_| self.open_effect().query == id) {
            let reads = q.take_reads();
            let open = self.open_effect();
            open.effect.reads = open.effect.reads.union(reads);
        }
        self.effects.push(EffectFrame::new(id, passed));
    }

    /// Move the reads recorded for `q` so far into `held`, leaving none: what
    /// is recorded next is what the step about to run reads.
    fn set_open_reads_aside(&mut self, q: &ReducerQuery, held: &mut OpenReads) {
        held.marked = held.marked.union(q.take_reads());
        let open = self.open_effect();
        held.settled = held.settled.union(std::mem::take(&mut open.effect.reads));
    }

    /// What `q` has read of `keyed` since `set_open_reads_aside`. All of it
    /// when a cycle beneath closed at a frame still open: what that frame
    /// reads is owed and not yet known ([`CutRead`]).
    fn open_reads_since_aside(&mut self, q: &ReducerQuery, keyed: super::Binders) -> super::Binders {
        let marked = q.take_reads();
        q.read(marked);
        let open = self.open_effect();
        if open.effect.cuts.iter().any(|c| !c.binders.intersect(keyed).is_empty()) {
            return keyed;
        }
        marked.union(open.effect.reads).intersect(keyed)
    }

    /// Put back what `set_open_reads_aside` took.
    fn restore_open_reads(&mut self, q: &ReducerQuery, held: OpenReads) {
        q.read(held.marked);
        let open = self.open_effect();
        open.effect.reads = open.effect.reads.union(held.settled);
    }

    /// Run `ask` with `derived` read in the open frame: a question derived
    /// from the open frame's that is put to the reducers here, without a
    /// frame of its own on the path. Its reads of the binders it was handed
    /// are the open question's; without this they are no one's.
    pub(super) fn asking<T>(&mut self, derived: &ReducerQuery, ask: impl FnOnce(&mut Self) -> T) -> T {
        self.push_effect(Some(derived));
        let out = ask(self);
        self.pop_effect(Some(derived));
        out
    }

    /// Close the innermost frame's effect and fold it into its parent.
    fn pop_effect(&mut self, q: Option<&ReducerQuery>) -> std::sync::Arc<ChaseTrace> {
        let mut frame = self.effects.pop().expect("push_effect pairs with pop_effect");
        if let Some(q) = q {
            frame.effect.reads = frame.effect.reads.union(q.take_reads());
        }
        // A cut at this frame is its own answer.
        let serial = frame.serial;
        frame.effect.cuts.retain(|c| c.frame != serial);
        if frame.serial != 0 && self.cut_frames.remove(&frame.serial) {
            self.closed.insert(
                frame.serial,
                ClosedFrame {
                    reads: frame.effect.reads,
                    through_invocant: frame.effect.through_invocant,
                    cuts: frame.effect.cuts.clone(),
                    refused: frame.effect.refused,
                },
            );
        }
        let passed = self.passed_into_open(frame.query, frame.passed);
        let closed = &self.closed;
        self.effects.last_mut().expect("the query's own effect frame is never popped").absorb(&frame.effect, passed, closed);
        std::sync::Arc::new(frame.effect)
    }

    /// Which of a frame's binders are the open frame's too: all of them when
    /// it asks the open frame's own question, else the ones it was handed.
    fn passed_into_open(&mut self, query: usize, passed: super::Binders) -> super::Binders {
        if query != 0 && self.open_effect().query == query {
            super::Binders::ALL
        } else {
            passed
        }
    }

    /// Close the frame a candidate's walk ran in (opened with `q`'s
    /// question) and hand back what it recorded, in the form the session
    /// keeps across queries: its cuts paid where their frames have closed
    /// and dropped where they are still open, since a later query's frames
    /// are other frames; its reads are the hit's to make (`CandidateAnswer`).
    fn pop_candidate_effect(&mut self, q: &ReducerQuery) -> std::sync::Arc<ChaseTrace> {
        let effect = self.pop_effect(Some(q));
        let settled = self.settled(&effect);
        std::sync::Arc::new(ChaseTrace { reads: super::Binders::NONE, cuts: Vec::new(), ..(*settled).clone() })
    }

    /// Record what a memoized subtree recorded when it was computed, reached
    /// again by `q` (`None`: a question of its own, which hands no binder up).
    fn replay(&mut self, q: Option<&ReducerQuery>, effect: &ChaseTrace) {
        let passed = match q {
            Some(q) => self.passed_into_open(query_id(q), q.passed()),
            None => super::Binders::NONE,
        };
        let closed = &self.closed;
        self.effects.last_mut().expect("the query's own effect frame is never popped").absorb(effect, passed, closed);
    }

    /// A state whose bottom frame is `q`'s own, so its reads are kept.
    pub(super) fn for_query(q: &ReducerQuery) -> Self {
        let mut s = Self::new(q.context.and_then(|ctx| ctx.index.lookup()).map(super::session::AsOf::now));
        s.effects[0].query = query_id(q);
        s.whole_query = true;
        if s.meter_root && crate::util::query_budget::trace_enabled() {
            s.budget.label(format!("{:?}", q.attachment));
        }
        s
    }

    /// `q`, asked once the query is spent: no answer, marked as cut.
    fn answers_cut(&mut self, q: &ReducerQuery) -> std::sync::Arc<ReducedValue> {
        self.settle_pending_reads(q);
        self.low_cut = Taint::TRUNCATED;
        std::sync::Arc::new(no_answer(q))
    }

    /// The query's budget stopped it: its answer is what it proved, open
    /// (`T|…`). A state nested in another query answers a frame of that
    /// one's, which the asker opens.
    pub(super) fn cut_short(&self) -> bool {
        self.meter_root && crate::util::query_budget::spent().is_some()
    }

    /// `t` as this state's query answers it (`cut_short`); `kind` names
    /// what it asked, for the cut counter.
    pub(super) fn answer_type(&self, t: Option<InferredType>, order: &dyn crate::model::file_analysis::TypeOrder, kind: &str) -> Option<InferredType> {
        if !self.cut_short() {
            return t;
        }
        note_cut_kind(kind);
        Some(t.map_or(InferredType::Unknown, |t| crate::model::file_analysis::join(&t, &InferredType::Unknown, order)))
    }

    /// The whole query's effect: its own frame, with every closed frame folded in.
    fn into_effect(mut self, q: &ReducerQuery) -> ChaseTrace {
        debug_assert_eq!(self.effects.len(), 1, "an effect frame left open");
        let mut effect = std::mem::take(&mut self.effects[0].effect);
        if self.effects[0].query == query_id(q) {
            effect.reads = effect.reads.union(q.take_reads());
        }
        effect
    }
}

/// May candidate `cached` contribute ANY answer to a class-keyed consult
/// (`Member{class, name}` when `attributed`, `Member{owner, name, Holds}`
/// otherwise)? The registry-sweep face of the rows-backed pre-filter
/// (`docs/prompt-relational-iteration.md`) for the many-provider shape a
/// package-`main` monoculture mints — where a no-answer sweep walks every
/// declaring file to learn nothing.
///
/// The rows can only speak for the candidate's BAG; the chase has three
/// candidate-LOCAL routes that answer without any bag witness for the
/// name, each gated here from the never-evicted lanes:
///   * the attempt walks the candidate's own `declared_parents` and
///     `declared_forwards` (and its
///     dynamic-parents marker — undecidable, so it always fails open);
///   * the rails the class looks in, keyed off the candidate's `rails`;
///   * declarative attachment names with no backing row — parametric
///     method declarations, plugin `Method` overrides, bridged entities
///     under a foreign container — carried per file as
///     `unrowed_attachment_names`, derived generically from the final bag
///     so no push site can bypass it.
/// Everything else an attempt can relay (the re-entrant sweep, the
/// idx-wide `above_cached` union, the global bridge enumeration) is
/// candidate-INDEPENDENT: the consumer's own chase arms reach it whether
/// or not this candidate is skipped.
///
/// Fail-open everywhere any input cannot speak.
pub(super) fn sweep_candidate_may_answer(
    idx: &dyn crate::model::file_analysis::CrossFileLookup,
    cached: &std::sync::Arc<crate::model::file_analysis::CachedModule>,
    class: &str,
    name: &str,
    attributed: bool,
) -> bool {
    let fa = &cached.analysis;
    if !fa.declared_parents(class).is_empty() || !fa.declared_forwards(class).is_empty() {
        return true;
    }
    if fa.has_dynamic_parents(class) {
        return true;
    }
    if crate::model::file_analysis::rails_reached_from(class, &fa.plugin.rails).next().is_some() {
        return true;
    }
    if fa
        .unrowed_attachment_names
        .binary_search_by(|n| n.as_str().cmp(name))
        .is_ok()
    {
        return true;
    }
    idx.candidate_bag_may_answer(cached, name, class, attributed)
}

/// Lay the attachment's `BrandOverlay` marks over its reduced value. After
/// reduction rather than inside a reducer, because marks ride whatever
/// answered: an `Invoke`, an edge, a plain type. A `MarksFrom` lays the
/// marks another value carries, read by chasing it.
impl ReducerRegistry {
    #[inline(never)]
    fn apply_brand_overlays(&self, bag: &WitnessBag, q: &ReducerQuery, v: ReducedValue, state: &mut QueryState) -> ReducedValue {
        let ReducedValue::Type(mut t) = v else { return v };
        // Marks land only on an `on_class` instance: a value nothing types
        // carries none until whole-program typing reaches it. In a value
        // that may be several (`Route|…`, a union), they land on each arm
        // that is one, and the rest stays as it was.
        let is_instance = |t: &InferredType, on_class: &str| {
            t.class_names().any(|c| c == on_class || q.context.is_some_and(|ctx| is_subclass_of(c, on_class, ctx)))
        };
        fn on_instances(t: InferredType, is: &dyn Fn(&InferredType) -> bool, mark: &mut dyn FnMut(InferredType) -> InferredType) -> InferredType {
            match t {
                InferredType::Open(known, by) => InferredType::Open(Box::new(on_instances(*known, is, mark)), by),
                InferredType::Union(arms) => arms.map(|a| on_instances(a.clone(), is, mark)),
                InferredType::AllOf(ref facts) => {
                    let marked = facts.iter().map(|f| on_instances(f.clone(), is, mark)).collect();
                    InferredType::all_of(marked, &crate::model::file_analysis::Unordered).unwrap_or(t)
                }
                t if is(&t) => mark(t),
                t => t,
            }
        }
        let holds_instance = |t: &InferredType, on_class: &str| t.receiver_arms().iter().any(|a| is_instance(a, on_class));
        // Inherited marks first: the value's own overlays set over them.
        let inherited = bag.brands_of(q.attachment).filter(|w| matches!(w.payload, WitnessPayload::MarksFrom { .. }));
        let own = bag.brands_of(q.attachment).filter(|w| !matches!(w.payload, WitnessPayload::MarksFrom { .. }));
        for w in inherited.chain(own) {
            match &w.payload {
                WitnessPayload::BrandOverlay { ns, on_class, set, drop } if holds_instance(&t, on_class) => {
                    t = on_instances(t, &|a| is_instance(a, on_class), &mut |a| a.overlay(ns, set, drop));
                }
                WitnessPayload::MarksFrom { ns, on_class, from } if holds_instance(&t, on_class) => {
                    let sub_q = q.derive(from)
                        .uncounted()
                        .with_receiver(None)
                        .with_args(super::reducers::CallArgs::default());
                    let set: Vec<(String, String)> = match self.query_rec(bag, &sub_q, state).operand() {
                        Some(Operand::Known(src)) => src
                            .marks()
                            .iter()
                            .filter(|m| m.ns == *ns)
                            .map(|m| (m.key.clone(), m.value.clone()))
                            .collect(),
                        // TODO(waited-marks): what marks it carries is its
                        // system's to say, and no term lays them. Rule: the marks are
                        // laid on the value once that system is solved.
                        Some(Operand::Waits(_)) | None => Vec::new(),
                    };
                    if !set.is_empty() {
                        t = on_instances(t, &|a| is_instance(a, on_class), &mut |a| a.overlay(ns, &set, &[]));
                    }
                }
                _ => {}
            }
        }
        ReducedValue::Type(t)
    }
}

impl ReducerRegistry {
    /// Did `q` enter the callable whose body holds `site` with a call?
    fn call_binds_site(&self, bag: &WitnessBag, q: &ReducerQuery, site: Point) -> bool {
        let Some(ctx) = q.context else { return false };
        let scope = ctx.scopes.at(site).map(|s| s.id);
        crate::model::file_analysis::owning_callable(ctx.scopes, scope).is_some_and(|sid| q.arg_shape().binds(bag, sid))
    }
}

/// The argument window `att` holds as the call `q` entered its callable
/// through passes it: the receiver first where the call has one, then the
/// arguments. The slots the callee states (`known`, its
/// invocant head) stand for the receiver, so they hold only under a call
/// that has one; a plain call's first argument is its first slot whatever
/// the callee guessed. Past the values the call was counted to pass the
/// window ends; past a spread nothing measured it goes on, unknown
/// (`ArgTypes`). The window of another callable, or of a call that counts
/// none of what it passes, is left a `Passed` no reducer answers, so it
/// reads as it does with no call. How many values it holds is
/// `window_length`'s.
fn passed_window(
    bag: &WitnessBag,
    q: &ReducerQuery,
    att: &WitnessAttachment,
    stated: &[crate::model::file_analysis::Held],
) -> ReturnExpr {
    let unresolved = || ReturnExpr::Passed { known: Vec::new() };
    let WitnessAttachment::Place(place) = att else { return unresolved() };
    let crate::model::file_analysis::Binding::Arguments(scope) = place.root else { return unresolved() };
    let owner = q.context.and_then(|ctx| ctx.scopes.get(scope.0 as usize)).and_then(|s| s.owner);
    let Some(owner) = owner else { return unresolved() };
    if !place.path.is_empty() || !q.arg_shape().binds(bag, owner) {
        return unresolved();
    }
    // The window holds the values the call passes, its receiver first: an
    // array argument splices its values in, so places are counted on the
    // measured list. What the sub states its head to be is the read with
    // no call (`ReturnExpr::Passed`'s `known`), never one a call overrides.
    match q.arg_shape().by_place().is_empty() && q.receiver().is_none() && q.arg_shape().untyped() == super::reducers::Untyped::NOTHING_SAID {
        true => unresolved(),
        false => ReturnExpr::Concrete(BagType::of(the_place_asked(bag, q).unwrap_or_else(|| passed_list(q, stated)))),
    }
}

/// What a sub's body states of the arguments its scope holds, first to last:
/// the object a method is found on, declared or named as one (`$self`). Which
/// class an unnamed first parameter is of is a guess, and a caller knows better.
pub(crate) fn stated_arguments(bag: &WitnessBag, scope: crate::model::file_analysis::ScopeId) -> Vec<InferredType> {
    let window = WitnessAttachment::Place(Box::new(crate::model::file_analysis::Place::variable(crate::model::file_analysis::Binding::Arguments(scope))));
    let named = |question: &crate::model::file_analysis::Question| matches!(question, crate::model::file_analysis::Question::ReadsAsMethod(crate::model::file_analysis::InvocantSaid::Name));
    let known = bag.for_attachment(&window).into_iter().find_map(|w| match &w.payload {
        WitnessPayload::ReturnExpr(ReturnExpr::Passed { known }) if !known.is_empty() => Some(known.iter().map(|t| t.handed_on().clone()).collect()),
        WitnessPayload::Where { question, then, .. } if named(question) => match &**then {
            WitnessPayload::Bound { ty: BoundType::Type(ty), .. } => ty.handed_on().slot(0, &crate::model::file_analysis::Unordered).map(|object| vec![object]),
            _ => None,
        },
        _ => None,
    });
    known.unwrap_or_default()
}

/// Whether the call `q` entered the callable of its place through, one that
/// names no object, passes a first argument something types. A question with
/// no call behind it reads nothing here, so it stays the one every asker
/// shares.
fn passes_first(bag: &WitnessBag, q: &ReducerQuery) -> bool {
    use crate::model::file_analysis::Binding;
    if q.supplied_receiver().is_some() || q.keyed().args.is_empty() {
        return false;
    }
    let (WitnessAttachment::Place(place), Some(ctx)) = (q.attachment, q.context) else { return false };
    let scope = match place.root {
        Binding::Arguments(scope) => scope,
        Binding::Lexical(sid) | Binding::Receiver(sid) => match ctx.symbols.get(sid.0 as usize) {
            Some(s) => s.scope,
            None => return false,
        },
        Binding::Package(..) => return false,
    };
    let owner = ctx.scopes.get(scope.0 as usize).and_then(|s| s.owner);
    if !owner.is_some_and(|owner| q.arg_shape().binds(bag, owner)) {
        return false;
    }
    // A list still being solved, as one with a call among its values is, has
    // no first value yet, and will.
    let list = one_of_the_passed(q, 0).unwrap_or_else(|| passed_list(q, &[]));
    list.names_a_pass() || list.slot(0, class_order(q)).is_some_and(|t| t.is_known())
}

/// Whether `t` is `callable`, a sub of the file `bag` is of.
fn holds_callable(t: &InferredType, callable: crate::model::file_analysis::SymbolId, bag: &WitnessBag, ctx: Option<&BagContext>) -> bool {
    use crate::model::file_analysis::HeldCallable;
    match t.held_callable() {
        Some(HeldCallable::Written(held)) => bag.here(held) == Some(callable),
        Some(HeldCallable::Named { package, name }) => {
            ctx.and_then(|ctx| ctx.symbols.get(callable.0 as usize)).is_some_and(|s| s.name == name && s.package.as_deref() == Some(package))
        }
        None => false,
    }
}

/// The question a write to `q`'s slot is read under, where that is not `q`:
/// on another object than the one asked about, the writer's `$self` and `@_`
/// are its own, and no call `q` came through says what they are.
fn writers_question<'q>(q: &ReducerQuery<'q>, on_own: bool) -> Option<ReducerQuery<'q>> {
    (!on_own && q.keyed().receiver.is_some()).then(|| q.uncalled())
}

/// Whether the sub around `at` may be a method of an object of `owner`: its
/// package is `owner`'s or one it inherits from, as far as is known.
fn may_run_on(q: &ReducerQuery, at: Point, owner: &str) -> bool {
    let Some(ctx) = q.context else { return true };
    let sub = crate::model::file_analysis::owning_callable(ctx.scopes, ctx.scopes.at(at).map(|s| s.id));
    let package = sub.and_then(|s| ctx.symbols.get(s.0 as usize)?.package.as_deref());
    let order = class_order(q);
    package.is_some_and(|p| order.ancestry(owner).isa(p) || !order.ancestry_closed(owner))
}

/// `passed_list` for a question that asks for one place of it, past what the
/// body has shifted off (`one_of_the_passed`).
fn the_place_asked(bag: &WitnessBag, q: &ReducerQuery) -> Option<InferredType> {
    one_of_the_passed(q, bag.passed_at(q.attachment, q.part(), q.point())?)
}

/// `passed_list` for a reader of the value at `at` alone: the others, which
/// it does not read, are anything. `None` where an entry may give any number
/// of values, so that what stands there turns on them.
fn one_of_the_passed(q: &ReducerQuery, at: usize) -> Option<InferredType> {
    use crate::model::file_analysis::{EntryGives, ListForm};
    use super::reducers::PassedAs;
    let args = q.arg_shape();
    let places = args.by_place().len();
    let receiver = q.receiver().as_ref();
    let one_each = args.passed_as().iter().all(|p| !matches!(p, PassedAs::Place(gives) if *gives != EntryGives::One));
    // An object with no receiver beside it is the whole list's to place.
    let placed = receiver.is_some() || !matches!(args.passed_as().last(), Some(PassedAs::Object));
    if !one_each || !placed || at >= places + usize::from(receiver.is_some()) {
        return None;
    }
    let mut entries: Vec<InferredType> = super::reducers::seen(args.by_place(), super::Binders::ARG_SHAPE).collect();
    let first = if at == 0 { q.object().or(receiver) } else { receiver }.cloned();
    if let Some(at) = at.checked_sub(usize::from(first.is_some())) {
        entries[at] = q.arg(at)?.clone();
    }
    let entries = first.into_iter().chain(entries).map(|t| (t, EntryGives::One)).collect();
    Some(InferredType::listed(entries, ListForm::Values, class_order(q)))
}

/// The list of values the call `q` entered its callable through passes, its
/// receiver first, with what it holds where the call says: those it holds
/// types of, then a spread nothing measured,
/// then the ones only counted.
fn passed_list(q: &ReducerQuery, stated: &[crate::model::file_analysis::Held]) -> InferredType {
    let first = q.object().or(q.receiver().as_ref()).cloned();
    passed_after(q, first, stated)
}

/// `passed_list`, `first` in the receiver's place.
fn passed_after(q: &ReducerQuery, first: Option<InferredType>, stated: &[crate::model::file_analysis::Held]) -> InferredType {
    use crate::model::file_analysis::{EntryGives, ListForm};
    let gives = q
        .args()
        .passed_as()
        .iter()
        .map_while(|p| match p {
            super::reducers::PassedAs::Place(gives) => Some(*gives),
            super::reducers::PassedAs::Name(_) | super::reducers::PassedAs::Object => None,
        })
        .chain(std::iter::repeat(EntryGives::One));
    let mut entries: Vec<_> = first.into_iter().map(|r| (r, EntryGives::One)).chain(q.args().by_place().iter().cloned().zip(gives)).collect();
    let untyped = q.args().untyped();
    let ends = |entries: &[_]| !matches!(InferredType::listed(entries.to_vec(), ListForm::Values, class_order(q)), InferredType::Sequence(s) if !s.is_exact());
    if untyped.open && (untyped.counted > 0 || ends(&entries)) {
        entries.push((InferredType::Unknown, EntryGives::List));
    }
    // Values an asker only counts, with no word of what they are, are what
    // the callable states of its own (`stated`, its invocant head).
    let stated = if entries.is_empty() { stated } else { &[] };
    entries.extend((0..untyped.counted as usize).map(|i| (stated.get(i).map_or(InferredType::Unknown, |h| h.open().into_owned()), EntryGives::One)));
    InferredType::listed(entries, ListForm::Values, class_order(q))
}

/// The values a spread argument gives, when its length is known: a list
/// or a hash whose every slot is proven. A value still waited for gives no
/// length yet, so it measures nothing, and its caller hands on the list whole.
fn measured_spread(t: &InferredType, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<Vec<InferredType>> {
    if !matches!(t, InferredType::Sequence(_) | InferredType::HashWithKeys { .. }) {
        return None;
    }
    let seq = t.spread(order).filter(|s| s.is_exact())?;
    Some(seq.slots().iter().map(|h| h.open().into_owned()).collect())
}

/// The values a list surely starts with, before any part of unknown length.
fn known_start(t: &InferredType) -> &[crate::model::file_analysis::Held] {
    let InferredType::Sequence(seq) = t else { return &[] };
    let start = seq.prefix();
    &start[..start.iter().take_while(|h| !matches!(&*h.open(), InferredType::Hopefully(_))).count()]
}

/// What a collection unpacked into a call is known to give.
struct Unpacking {
    places: Vec<InferredType>,
    names: Vec<(String, InferredType)>,
    /// Whether that is all of it.
    whole: bool,
}

/// What a collection unpacked into a call gives: a list's values in their
/// places, as many as its start is known to hold, or a keyed value's under
/// their keys. A key not proven there may be left to a default, and one that
/// is a number is a place php counts, so neither is measured.
fn unpacked(t: &InferredType, fills: super::Unpacked) -> Option<Unpacking> {
    use crate::model::file_analysis::Held;
    let proven = |h: &Held| match h.open().into_owned() {
        InferredType::Hopefully(_) => None,
        t => Some(t),
    };
    match t {
        InferredType::Sequence(seq) if fills != super::Unpacked::Names => {
            let places: Vec<_> = known_start(t).iter().map(|h| h.open().into_owned()).collect();
            let whole = seq.is_exact() && places.len() == seq.slots().len();
            Some(Unpacking { places, names: Vec::new(), whole })
        }
        InferredType::HashWithKeys { keys, rest: None, .. } if fills != super::Unpacked::Places => {
            let named = |(k, v): &(String, Option<Held>)| {
                let value = v.as_ref().map_or(Some(InferredType::Unknown), proven)?;
                k.parse::<i64>().is_err().then(|| (k.clone(), value))
            };
            Some(Unpacking { places: Vec::new(), names: keys.iter().map(named).collect::<Option<_>>()?, whole: true })
        }
        _ => None,
    }
}

/// How many values the argument array of `scope` holds where `read` reads
/// it (a place, `&f;`'s own `@_`, where the call at `site` does), under the
/// call `q` entered that callable through: what the call passed. `None`
/// without such a call, past a spread nothing measured, or once the array
/// was written, whose value then says how many.
fn window_length(bag: &WitnessBag, q: &ReducerQuery, site: Point, read: &WitnessAttachment, scope: crate::model::file_analysis::ScopeId) -> Option<usize> {
    let at = match read {
        WitnessAttachment::Expr(at) => at.start,
        place if place.is_temporal() => site,
        _ => return None,
    };
    let owner = q.context?.scopes.get(scope.0 as usize)?.owner?;
    if !q.arg_shape().binds(bag, owner) || !q.arg_shape().whole() {
        return None;
    }
    let place = Box::new(crate::model::file_analysis::Place::variable(crate::model::file_analysis::Binding::Arguments(scope)));
    let ws = bag.for_attachment(&WitnessAttachment::Place(place.clone()));
    let entry = ws.iter().find(|w| matches!(w.payload, WitnessPayload::ReturnExpr(ReturnExpr::Passed { .. })))?.span.start;
    let edits = bag.for_attachment(&WitnessAttachment::PlaceWrites(place));
    if ws.iter().any(|w| w.span.start > entry && w.span.start <= at && stands_as_value(w)) || edits.iter().any(|w| w.span.start <= at && !is_escape(w)) {
        return None;
    }
    let InferredType::Sequence(passed) = passed_list(q, &[]) else { return None };
    passed.is_exact().then(|| passed.slots().len())
}

/// A value `w`'s place holds from its site on, whatever it held before.
fn stands_as_value(w: &Witness) -> bool {
    matches!(w.payload, WitnessPayload::InferredType(_) | WitnessPayload::OverInvocant(_) | WitnessPayload::Reset | WitnessPayload::Edge(_) | WitnessPayload::Blessed { .. } | WitnessPayload::Kept(_))
}

fn receiver_key(r: &Option<InferredType>) -> Option<String> {
    r.as_ref().map(|t| format!("{t:?}"))
}

/// Does the file or the index know a class right below `class`?
fn has_children(ctx: &BagContext, class: &str) -> bool {
    !ctx.package_parents.local_children(class).is_empty() || ctx.index.lookup().is_some_and(|idx| !idx.direct_children_of(class).is_empty())
}

/// Every class whose code runs on an object of `class` that a constructor of
/// `home` made: those the object may be of, and each class above one of them
/// or above `home`, `home` first.
fn classes_run_on(ctx: &BagContext, class: &InferredType, home: &str) -> Vec<String> {
    let mut met = vec![home.to_string()];
    met.extend(class.class_names().filter(|c| *c != home).map(str::to_string));
    let mut at = 0;
    while at < met.len() {
        for p in crate::model::file_analysis::parents_of(&met[at], ctx.package_parents, ctx.index.lookup(), ctx.rails) {
            if !met.contains(&p) {
                met.push(p);
            }
        }
        at += 1;
    }
    met
}

/// Each file declaring `class`, with those of `keys` it spells: all of them
/// where it writes slots it does not name. One whose rows never spell a name,
/// and that writes none unnamed, is not read.
fn files_naming(idx: &dyn crate::model::file_analysis::CrossFileLookup, class: &str, keys: &crate::model::file_analysis::SharedKeys) -> Vec<(std::sync::Arc<crate::model::file_analysis::FileAnalysis>, Vec<String>)> {
    let mut out = Vec::new();
    for (_, cached) in super::session::visible_declarers(idx, class).each() {
        let any = cached.analysis.writes_unnamed_slots;
        let named: Vec<String> = keys.iter().map(|(name, _)| name).filter(|name| any || idx.candidate_bag_may_answer(cached, name, class, false)).cloned().collect();
        if !named.is_empty() {
            out.push((idx.bag_present(cached), named));
        }
    }
    out
}

/// The slots an object is brought by the value it is made of, each as the
/// constructor's file leaves it.
fn brought_by(taken: super::solver::engine::Taken, order: &dyn crate::model::file_analysis::TypeOrder) -> Vec<(String, Option<crate::model::file_analysis::Held>)> {
    use super::solver::engine::SaidOfSlot;
    use crate::model::file_analysis::Held;
    let held = match Operand::of(taken.held) {
        Operand::Known(InferredType::Object { inside, .. }) => Operand::of(inside.open().into_owned()),
        held => held,
    };
    let keys = match held {
        Operand::Known(InferredType::HashWithKeys { keys, .. }) => keys,
        Operand::Known(_) => return Vec::new(),
        // Solved in one system with the object (a constructor that hands
        // itself what it made): the object says nothing of what it was
        // brought, and its class answers, as something open.
        // TODO(blessed-in-its-own-system): say it as a term of the system.
        Operand::Waits(_) => {
            crate::util::ghost_stats::count("object.taken_unsolved");
            return Vec::new();
        }
    };
    let as_left = |(name, t): &(String, Option<Held>)| {
        let t = t.as_ref()?.open().into_owned();
        let t = match taken.said.iter().find(|(n, _)| n == name).map(|(_, said)| said) {
            None => settable_as(taken.open, t, order)?,
            Some(SaidOfSlot::Replaced) => return None,
            Some(SaidOfSlot::Stands { also, settable }) => {
                let t = also.as_ref().map_or_else(|| t.clone(), |also| crate::model::file_analysis::join(&t, also, order));
                settable_as(*settable, t, order)?
            }
        };
        t.is_known().then(|| (name.clone(), Some(Held::new(t))))
    };
    keys.iter().filter_map(as_left).collect()
}

/// What an object says of a slot, given `t` as it is made. Where the slot has
/// a setter, whoever holds the object may have called it since: `t`, or what
/// the class says of the slot, or anything else. An empty one is no claim that
/// it stays empty. `None` where that says nothing.
fn settable_as(settable: bool, t: InferredType, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<InferredType> {
    let t = match settable {
        false => t,
        true => crate::model::file_analysis::join(&t.without_undef()?, &InferredType::Unknown, order),
    };
    t.is_known().then_some(t)
}

/// The class an object is of where it may as well be of a child, so a
/// method called on it may be a child's.
fn or_below(recv: &InferredType) -> Option<&str> {
    match recv.defined_part()?.bare() {
        InferredType::FirstParam { package } => Some(package),
        InferredType::ClassName(of) => (!of.exact).then_some(&of.class),
        _ => None,
    }
}

/// The receiver a method body is solved under: the symbolic `Self` of the
/// receiver's class (`FirstParam`), so a call from outside and a call the
/// body makes through its own invocant ask one question, and a recursion
/// closes at its first recurrence instead of once per spelling. The caller
/// gets its own value back through `settle_self`. A value holding more than
/// its class (a parametric flavor, plugin marks, a hoped term) is something
/// a body can read beyond dispatch, so it stays the key. So does an object
/// of exactly a class that has children, whose own calls on itself never run
/// a child's method, and one a held index may know children of.
///
/// What the object holds is no part of it: that goes with the arguments
/// (`PassedArgs::on`), so a body that reads no slot is keyed by the class.
fn self_receiver(recv: Option<InferredType>, ctx: Option<&BagContext>) -> Option<InferredType> {
    let count = crate::util::ghost_stats::count;
    match recv.map(InferredType::into_bare) {
        Some(InferredType::ClassName(of)) if of.exact && ctx.is_some_and(|c| c.index.holds_exits() || has_children(c, &of.class)) => {
            count("recv_class.exactly");
            Some(InferredType::ClassName(ObjectOf { supposed: false, ..of }))
        }
        Some(InferredType::ClassName(class)) => {
            count("recv_class.self");
            Some(InferredType::FirstParam { package: class.class })
        }
        Some(t @ InferredType::FirstParam { .. }) => {
            count("recv_class.already_self");
            Some(t)
        }
        Some(t) => {
            count(match &t {
                InferredType::Parametric(_) => "recv_class.value_key.parametric",
                InferredType::Branded { .. } => "recv_class.value_key.branded",
                InferredType::Hopefully(_) => "recv_class.value_key.hopefully",
                _ if t.class_name().is_none() => "recv_class.value_key.classless",
                _ => "recv_class.value_key.other",
            });
            Some(t)
        }
        None => None,
    }
}

/// An answer solved under `self_receiver(receiver)`, as the call passing
/// `args` hands it on: the Self its body ran under is the receiver again.
/// Only that one: an invocant of any other class is some other call's (an
/// argument the caller passed its own object as). So an invocant this misses
/// (inside a value still being solved, or a right side nobody typed yet)
/// names its class all the same, and no later reader takes it for its own.
/// Where the caller passed its own object of the receiver's very class, the
/// answer may be either, so it stays that object, which may be of a child.
/// Only a body asked `under` that symbol names its own object by it. One asked
/// on an object of exactly a class names that object, so an invocant in its
/// answer is one it was passed: the caller's, which stands.
#[allow(clippy::too_many_arguments)]
fn settle_self(state: &QueryState, t: InferredType, under: Option<&InferredType>, receiver: Option<&InferredType>, object: Option<&InferredType>, args: &[InferredType], order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
    let (Some(InferredType::FirstParam { package: own }), Some(receiver)) = (under, receiver) else { return t };
    if t.names_a_pass() {
        return settle_on(t, receiver, object.unwrap_or(receiver), args, order);
    }
    if !t.names_invocant_of(own) {
        return t;
    }
    // The answer is known but for whose object it names, so it waits only for
    // what may be the caller's own.
    let args: Vec<InferredType> = args.iter().filter(|a| state.may_name_invocant(a, own)).cloned().collect();
    settle_on(t, receiver, object.unwrap_or(receiver), &args, order)
}

/// `settle_self`, the invocant put back as `object`: the receiver, or a
/// wider one the method was asked for. An answer the solver still holds, or
/// one that is an invocant while what the call passes is held, is a term
/// over it: what it names is not known yet, and an invocant left in it would
/// be taken for the reader's own.
fn settle_on(t: InferredType, receiver: &InferredType, object: &InferredType, args: &[InferredType], order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
    use super::solver::engine::{mint_aux, AuxOp, SettledOn};
    let InferredType::ClassName(of) = receiver.bare() else { return t };
    let args_held = args.iter().any(InferredType::names_a_pass);
    if !t.names_a_pass() && !(args_held && t.names_invocant_of(&of.class)) {
        return t.settle_self(order, receiver, object, args);
    }
    let may_name = |a: &&InferredType| a.names_a_pass() || a.names_invocant_of(&of.class);
    let on = SettledOn { own: of.class.clone(), object: object.clone(), args: args.iter().filter(may_name).cloned().collect() };
    mint_aux(t, AuxOp::Settled(Box::new(on)))
}

/// A type its sub states over the object it is called on
/// (`WitnessPayload::OverInvocant`), read under a call: that object is the
/// call's `receiver`.
fn bind_invocant(t: InferredType, receiver: Option<&InferredType>, order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
    if receiver.is_none() {
        return t;
    }
    let receiver = receiver.cloned();
    t.settle_invocant(order, &mut |package| fresh_dispatch_receiver(&receiver, package))
}

/// Receiver to substitute when a chase reaches a *fresh* method dispatch
/// on `Member{package}` (an `Edge` into a class's
/// method): the receiver is that call's invocant, i.e. `class`. A fluent
/// `ReturnExpr(Receiver)` substitutes the dispatch class.
///
/// But when the outer query already carries the invocant's *resolved
/// value* and that value's class identity IS `class`, prefer the richer
/// value — it carries parametric structure (`Box<int>`) that a bare
/// `ClassName(class)` drops, which is exactly what `Operator(ParamOf(..))`
/// needs to project an argument. Same class, strictly more information; the value answers the
/// projection (rule #10), the chase never inspects the shape.
fn fresh_dispatch_receiver(
    incoming: &Option<InferredType>,
    class: &str,
) -> InferredType {
    if let Some(t) = incoming {
        // A receiver the solver holds by name, whole or as an arm (a stored
        // system's free receiver copied through `my $class = ref $i || $i`),
        // says its class once the system is solved: naming none yet is not
        // naming none.
        if t.holds_solver_name() {
            return t.clone();
        }
        // The invocant is whatever the call passed (`$obj->Maker::build`
        // on an Invoker is an Invoker); only a receiver naming no class
        // falls back to the class the method was found in.
        if t.class_names().next().is_some() {
            return t.clone();
        }
    }
    InferredType::ClassName(class.into())
}

/// Is `child` a (transitive) subclass of `ancestor`? Bounded BFS over `parents_of`.
fn is_subclass_of(child: &str, ancestor: &str, ctx: &BagContext) -> bool {
    let mut seen: super::QuerySet<String> = super::QuerySet::default();
    let mut queue: std::collections::VecDeque<String> =
        std::collections::VecDeque::from([child.to_string()]);
    let mut steps = 0;
    while let Some(c) = queue.pop_front() {
        steps += 1;
        if steps > 64 {
            break;
        }
        if !seen.insert(c.clone()) {
            continue;
        }
        for p in crate::model::file_analysis::parents_of(
            &c,
            ctx.package_parents,
            ctx.index.lookup(),
            ctx.rails,
        ) {
            if p == ancestor {
                return true;
            }
            if !seen.contains(&p) {
                queue.push_back(p);
            }
        }
    }
    false
}

/// File a candidate's verdict in the sweep tier, unless a spent budget may
/// have stopped some frame of it: that is its query's path, no file's.
fn remember_sweep(
    idx: &dyn crate::model::file_analysis::CrossFileLookup,
    path: &std::path::Path,
    key: &super::ConsultVerdictKey,
    value: &ReducedValue,
    read: super::Binders,
    paid: Paid,
) {
    if crate::util::query_budget::spent().is_none() {
        idx.remember_sweep_consult(path, key, value, read, paid.node());
    }
}

/// Count a query its budget stopped, by the lane that ran out and the kind
/// of attachment it asked.
pub(super) fn note_cut(att: &WitnessAttachment) {
    note_cut_kind(att.kind_name());
}

/// `note_cut` for a query asked by name rather than by one attachment.
pub(super) fn note_cut_kind(kind: &str) {
    let Some(lane) = crate::util::query_budget::spent() else { return };
    if crate::util::ghost_stats::enabled() {
        crate::util::ghost_stats::count(&format!("budget.cut.{}.{kind}", lane.name()));
    }
}

/// `v`, what a query its budget stopped had proven, as that query answers
/// it: joined with what nothing could name (`T|…`).
fn opened(q: &ReducerQuery, v: ReducedValue) -> ReducedValue {
    match v {
        ReducedValue::Type(t) => ReducedValue::Type(crate::model::file_analysis::join(&t, &InferredType::Unknown, class_order(q))),
        ReducedValue::None if q.attachment.asks_effects() => ReducedValue::Effects(super::types::Ends::all()),
        ReducedValue::None => ReducedValue::Type(InferredType::Unknown),
        ReducedValue::Effects(_) => ReducedValue::Effects(super::types::Ends::all()),
    }
}

/// The bytes a fresh reduction charges: its answer, one node per node of
/// the type it carries, and the per-query memo entry it is filed under.
/// What a frame's answer `v` adds to what the query holds: its nodes, less
/// the shared lists an answer `beneath` it (one the frame asked for, which
/// was charged where it was made) already holds. An answer that holds the
/// one below it (`$v2 = { a => $v1 }`, N deep) is then charged N nodes in
/// all, not N²/2: the meter counts what the query keeps, not each answer's
/// tree. The count reads only the frame's own answers, so a memo hit that
/// replays the frame's cost replays this. It stays an upper bound: two
/// sibling answers sharing a node neither was handed by the other still
/// charge it twice.
fn answer_bytes(v: &ReducedValue, beneath: &[std::sync::Arc<ReducedValue>]) -> u64 {
    const NODE: u64 = 64;
    const ENTRY: u64 = (std::mem::size_of::<PathMemoKey>() + std::mem::size_of::<MemoEntry>()) as u64;
    let mut seen: super::QuerySet<usize> = Default::default();
    for b in beneath {
        match &**b {
            ReducedValue::Type(t) => {
                t.any_node_beyond(&mut seen, &mut |_| false);
            }
            ReducedValue::Effects(_) | ReducedValue::None => {}
        }
    }
    let nodes = match v {
        ReducedValue::Type(t) => {
            let mut n = 0u64;
            t.any_node_beyond(&mut seen, &mut |_| {
                n += 1;
                false
            });
            n
        }
        ReducedValue::Effects(_) | ReducedValue::None => 0,
    };
    std::mem::size_of::<ReducedValue>() as u64 + nodes * NODE + ENTRY
}

/// What a question nothing answers gets: nothing, except a question of how
/// something ends, whose "no evidence" is a value of its own, the top
/// (`docs/adr/cfg-tier.md` §Effects: bottom and top are never conflated).
/// Does a read of `att` keep `Never`? An evaluation does, and so does a
/// place, or a flow join of one, read at a point: no value reaches there.
/// An unpointed read of a place or member asks for every value it holds,
/// and none is no answer. Only a place's question reads the point here: a
/// read marked on any other would file every answer above it at its point.
fn keeps_never(q: &ReducerQuery) -> bool {
    let att = q.attachment;
    let place = att.is_temporal() || matches!(att, WitnessAttachment::Join { .. });
    att.is_evaluation() || (place && q.askers_point().is_some())
}

fn no_answer(q: &ReducerQuery) -> ReducedValue {
    if q.attachment.asks_effects() {
        ReducedValue::Effects(super::types::Ends::all())
    } else {
        ReducedValue::None
    }
}

thread_local! {
    /// Set when an edge chase reads an `Expr(span)` attachment — the marker
    /// for "this answer needed the raw derivation, not just a conclusion".
    static TOUCHED_EXPR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}


/// How many times a query's work budget has cut a chase on this thread. Read
/// as a difference across a region: a rise means an answer computed inside
/// it is the budget's, not the bag's.
pub(crate) fn query_rec_truncations() -> u64 {
    crate::util::query_budget::cuts()
}

#[cfg(test)]
thread_local! {
    static QUERY_REC_BODIES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Entries the open memo holds for `att`, whatever binders each was asked
/// under: one question asked from two places is one entry.
#[cfg(test)]
pub(crate) fn fold_memo_entries(att: &WitnessAttachment) -> usize {
    FOLD_MEMO.with(|m| {
        m.borrow().as_ref().map_or(0, |memo| {
            let older = memo.older.iter().flat_map(|o| o.0.keys().filter(|k| !memo.answers.contains_key(*k)));
            memo.answers.keys().chain(older).filter(|k| matches!(k, MemoKey::Fold(fk) if fk.0 .1 == *att)).count()
        })
    })
}

/// Attachments this thread actually reduced, memo hits excluded: the work a
/// region did, deterministically, for the cost pins. Read as a difference.
#[cfg(test)]
pub(crate) fn query_rec_bodies() -> u64 {
    QUERY_REC_BODIES.with(|c| c.get())
}

#[cfg(test)]
thread_local! {
    static MATERIALIZE_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Witnesses this thread's materializations read: the per-query width the
/// cost pins measure. Read as a difference.
#[cfg(test)]
pub(crate) fn materialize_reads() -> u64 {
    MATERIALIZE_READS.with(|c| c.get())
}

#[cfg(test)]
thread_local! {
    static WRITES_LAID: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Writes this thread's reads laid over what stood under them. Read as a
/// difference.
#[cfg(test)]
pub(crate) fn writes_laid() -> u64 {
    WRITES_LAID.with(|c| c.get())
}

#[derive(Default)]
pub struct ReducerRegistry {
    reducers: Vec<Box<dyn WitnessReducer>>,
}

/// A write's base is the loop head it sits inside, still being solved.
struct LoopPass;

thread_local! {
    static PASS_NAMES: std::cell::Cell<u32> = const { std::cell::Cell::new(1) };
}

impl ReducerRegistry {
    pub fn new() -> Self {
        Self { reducers: Vec::new() }
    }

    pub fn with_defaults() -> Self {
        let mut r = Self::new();
        // Order is load-bearing — earlier reducers claim first.
        // Plugin overrides short-circuit before any inferred fold.
        r.register(Box::new(PluginOverrideReducer));
        // ReturnExpr is symbol-declarative — before every value-side
        // reducer so a sub's declared shape (Mojo `has`'s UnionOnArgs)
        // wins over per-arity
        // observations or primary-sym writeback.
        r.register(Box::new(ReturnExprReducer));
        // SymbolReturnArmFold claims the dedicated `SymbolReturnArm(_)`
        // shape.
        r.register(Box::new(SymbolReturnArmFold));
        // BranchArmFold claims the dedicated `BranchArm(_)` shape — no
        // overlap with the Variable/Expr folds below, so order here is
        // not load-bearing.
        r.register(Box::new(BranchArmFold));
        // `Join{..}` is a disjoint attachment shape; order isn't load-bearing.
        r.register(Box::new(JoinFold));
        r.register(Box::new(FrameworkAwareTypeFold));
        r.register(Box::new(ExprReturn));
        // Member primary-fallback after ReturnExprReducer so
        // per-arity declarations win when one matches.
        r.register(Box::new(MemberReturnsReducer));
        // TypeName is a disjoint attachment shape (typedef/using aliases),
        // so order isn't load-bearing — grouped with the other class-keyed
        // fallbacks. The `ClassName(name)` terminal lives in query_rec_body.
        r.register(Box::new(TypeNameReducer));
        // The two `Member{.., Holds}` reducers claim disjoint PAYLOADS on one
        // attachment: FieldValueReducer the slot's materialized value edge
        // (what a `ValueHop` reads), DomainCoherenceFold the `DomainCompare`
        // vote. Value first is load-bearing — the domain is a human-surface
        // refinement and must never be the type that flows.
        r.register(Box::new(FieldValueReducer));
        r.register(Box::new(DomainCoherenceFold));
        // The effect lane's attachments carry no type payload, so its fold
        // is disjoint from every type fold; it answers only an effect
        // question, whatever it claims.
        r.register(Box::new(EffectFold));
        // Last — fallback for "this Symbol's stored return type".
        r.register(Box::new(SubReturnReducer));
        r
    }

    /// The reducers that claim `w`, by name.
    #[cfg(test)]
    pub(crate) fn claimants(&self, w: &Witness) -> Vec<&str> {
        self.reducers.iter().filter(|r| r.claims(w)).map(|r| r.name()).collect()
    }

    pub fn register(&mut self, r: Box<dyn WitnessReducer>) {
        self.reducers.push(r);
    }

    #[cfg(test)]
    /// `query`, and what the answer depends on beyond the bag
    /// (`ChaseEffect`).
    pub fn query_traced(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
    ) -> (ReducedValue, ChaseEffect) {
        let budget_cuts_before = crate::util::query_budget::cuts();
        let outermost = !crate::util::query_budget::metering();
        let (out, effect) = self.query_effect(bag, q, Reads::Whole);
        let budget_cut = crate::util::query_budget::cuts() != budget_cuts_before;
        // A cut nested in another query stopped one frame of that query's,
        // which no consumer may keep.
        let chase = ChaseEffect {
            reads: effect.reads,
            through_invocant: effect.through_invocant,
            truncated: budget_cut && !outermost,
            cut: budget_cut && outermost,
        };
        (out, chase)
    }

    /// Query the registry for the first reducer returning a non-`None`
    /// value. Edge materialization runs first: `Edge(target)` witnesses
    /// on the queried attachment are chased via recursive query and
    /// replaced by synthetic `InferredType` witnesses (preserving source
    /// + span) before reducers see the list, so edges compose with
    /// existing reducers without reducer-side awareness.
    ///
    /// The cycle guard is threaded across both edge chases (within one
    /// bag) and the inheritance fallback (which crosses bags), closing
    /// mutual-inheritance loops that span files.
    pub fn query(&self, bag: &WitnessBag, q: &ReducerQuery) -> ReducedValue {
        self.query_reading(bag, q, Reads::Whole)
    }

    /// `query` for a reader that reads `reads` of the answer.
    pub fn query_reading(&self, bag: &WitnessBag, q: &ReducerQuery, reads: Reads) -> ReducedValue {
        // An invocant is a value of the chase and of the stored systems.
        // A reader outside gets the object its query named, or the class.
        match self.query_value(bag, q, reads) {
            ReducedValue::Type(t) => ReducedValue::Type(t.for_reader(class_order(q))),
            v => v,
        }
    }

    /// `query_reading` with each invocant the answer holds left unsettled.
    pub fn query_value(&self, bag: &WitnessBag, q: &ReducerQuery, reads: Reads) -> ReducedValue {
        self.query_effect(bag, q, reads).0
    }

    /// `q`, cut in what its asker had left, asked again on a lane of its
    /// own (`query_budget::own_lane`): the lane's own frame files the
    /// answer, cut or whole. `None` when the answer names something the
    /// lane's scope minted (a pass, an aux unknown, a lazy right side),
    /// which does not outlive it: the asker keeps its own walk.
    fn answer_on_own_lane(&self, bag: &WitnessBag, q: &ReducerQuery, stamp: &FoldMemoStamp, key: u64) -> Option<(std::sync::Arc<ReducedValue>, std::sync::Arc<ChaseTrace>)> {
        let walk = || {
            let mut own = QueryState::for_query(q);
            own.meter_root = true;
            let v = self.query_rec(bag, q, &mut own).filed();
            (v, own.into_effect(q))
        };
        let stands = |(v, _): &(std::sync::Arc<ReducedValue>, ChaseTrace)| match &**v {
            ReducedValue::Type(t) => !t.names_a_pass() && !t.holds_lazy() && !super::solver::engine::reaches_unknown(t),
            ReducedValue::Effects(_) | ReducedValue::None => true,
        };
        let ((v, effect), _) = on_own_lane(stamp, key, walk, stands)?;
        Some((v, std::sync::Arc::new(effect)))
    }

    /// The value the file `cached` holds writes at `at`, read off its stored
    /// row for it: the file itself is read the first time alone, or where no
    /// row can say it. `ctx` is the file's own, with the asker's index.
    pub fn written_in(&self, cached: &std::sync::Arc<crate::model::file_analysis::CachedModule>, at: crate::model::file_analysis::Span, ctx: &BagContext, reads: Reads) -> ReducedValue {
        let Some(idx) = ctx.index.lookup() else { return ReducedValue::None };
        let ladder = ClassLadder::of_a_value();
        let att = WitnessAttachment::Expr(at);
        let whole = |full: &FileAnalysis| self.query_reading(&full.witnesses, &ReducerQuery::new(&att, Some(&full.bag_context(Some(idx)))), reads);
        let Some(stamp) = cached.analysis.equations_stamp() else { return whole(&idx.bag_present(cached)) };
        let key = stored::written_at(at);
        let row = match idx.reserve_stored_row(&cached.path, stamp, &key) {
            true => {
                crate::util::ghost_stats::count("needs.receiver_solved");
                let full = idx.bag_present(cached);
                let ctx = full.bag_context(None);
                let row = self.residual_row(&full.witnesses, &ctx, &ReducerQuery::new(&att, Some(&ctx)), &ladder);
                idx.record_stored_row(&cached.path, stamp, &key, row.clone());
                Some(std::sync::Arc::new(row))
            }
            false => idx.stored_row(&cached.path, stamp, &key),
        };
        let q = ReducerQuery::new(&att, Some(ctx));
        let bag = WitnessBag::of_rows(&cached.path, stamp);
        let answered = row.and_then(|row| {
            let mut held = true;
            let (v, _) = self.query_effect_by(&bag, &q, reads, |state| {
                let v = self.answer_stored(cached, &bag, &q, &ladder, state, &row, None, CallArgs::default());
                held = v.is_some();
                std::sync::Arc::new(v.unwrap_or(ReducedValue::None))
            });
            held.then_some(v)
        });
        match answered {
            Some(ReducedValue::Type(t)) => ReducedValue::Type(t.for_reader(class_order(&q))),
            Some(v) => v,
            None => {
                crate::util::ghost_stats::count("needs.receiver_read_back");
                whole(&idx.bag_present(cached))
            }
        }
    }

    fn query_effect(&self, bag: &WitnessBag, q: &ReducerQuery, reads: Reads) -> (ReducedValue, ChaseTrace) {
        self.query_effect_by(bag, q, reads, |state| match bag.part_named(q.attachment, &reads.part()) {
            part @ Part::Under(_) => self.query_rec(bag, &q.whole().for_part(part), state).filed(),
            part @ (Part::Identity | Part::Unblessed) => self.query_rec(bag, &q.whole().for_part(part), state).filed(),
            Part::Whole | Part::Written => self.query_rec(bag, q, state).filed(),
        })
    }

    /// A query from outside the chase: what `ask` answers, told to a reader of
    /// `reads`.
    fn query_effect_by(&self, bag: &WitnessBag, q: &ReducerQuery, reads: Reads, ask: impl FnOnce(&mut QueryState) -> std::sync::Arc<ReducedValue>) -> (ReducedValue, ChaseTrace) {
        // A query with no scope open answers through one of its own, so a
        // slot read resolves the bucket's owners by the same index a scoped
        // query does: an index-free answer does not depend on where it is asked.
        let _own_scope = q.context.and_then(|ctx| ctx.index.answering()).is_none().then(FoldMemoScope::enter_unless_open);
        let _held = QueryHeld::open();
        let mut state = QueryState::for_query(q);
        state.asked_bag = Some(bag.id());
        // Does the answer to the shape that dominates cross-file traffic
        // read an `Expr(span)` witness? Measured at the top-level query
        // only — inner hops are the thing being counted, not separate
        // questions.
        let top_moc = matches!(q.attachment, WitnessAttachment::Member { aspect: crate::model::witnesses::MemberAspect::Returns, .. });
        if top_moc {
            // Attribution: what share of top-level moc queries are main-keyed?
            // Two buckets, not per-package keys — a script-heavy corpus mints
            // these from every plain call, and the question a fix must answer
            // is main's SHARE, not a cardinality-unbounded census.
            if crate::util::ghost_stats::enabled() {
                if let WitnessAttachment::Member { owner: package, aspect: crate::model::witnesses::MemberAspect::Returns, .. } = &q.attachment {
                    crate::util::ghost_stats::count(if package == "main" {
                        "mocpkg.main"
                    } else {
                        "mocpkg.other"
                    });
                }
            }
            TOUCHED_EXPR.with(|c| c.set(false));
        }
        // Sole boundary where an owned `ReducedValue` is required; the
        // internal recursion threads `Arc` to avoid deep clones per hop.
        let answered = ask(&mut state);
        // The right sides forced below are other questions, asked in what
        // this one left of the budget: one cut there is asked again on a
        // lane of its own, never filed as if it had had the whole budget.
        state.whole_query = false;
        let out = match (*answered).clone() {
            ReducedValue::Type(t) => {
                let t = self.force_leaving(bag, q.context, &mut state, t, reads);
                ReducedValue::Type(state.leaving(t))
            }
            out => out,
        };
        // `Never` types an evaluation, never a slot, so it never reaches a
        // return type, a conclusion or the Surface. Told only here: inside
        // the chase "no answer" is the top and `Never` the bottom, and a hop
        // that swapped them would answer a cycle by which of its frames was
        // asked first.
        let out = match out {
            ReducedValue::Type(InferredType::Never) if !keeps_never(q) => ReducedValue::None,
            // Inside the chase an untyped value is "no answer" or `Unknown`
            // by which of a cycle's frames was asked first, and both are the
            // top. An asker hears one of them. A member, a parameter or a
            // return says more with `Unknown`: it is there, and untyped.
            ReducedValue::Type(InferredType::Unknown) if q.attachment.reads_a_value() => ReducedValue::None,
            out => out,
        };
        let out = match state.cut_short() {
            true => {
                note_cut(&q.attachment);
                opened(q, out)
            }
            false => out,
        };
        let effect = state.into_effect(q);
        if top_moc {
            crate::util::ghost_stats::count(if TOUCHED_EXPR.with(|c| c.get()) {
                "moc.touched_expr"
            } else {
                "moc.no_expr"
            });
        }
        (out, effect)
    }

    /// Returns an `Arc` so the memo, the cycle-guard early-outs, and the
    /// edge-chase recursion all share one heap allocation per resolved
    /// node instead of deep-cloning a (String-bearing) `ReducedValue` on
    /// every store, hit, and return.
    pub(super) fn query_rec(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
    ) -> Read {
        if let Some(question) = another_key(bag, q, state) {
            let held = hold_asked(question, q, None);
            return Read::of(std::sync::Arc::new(ReducedValue::Type(match self.written_as_called(bag, q, state, q.attachment) {
                Some(written) => crate::model::file_analysis::join(&held, &written, class_order(q)),
                None => held,
            })));
        }
        // A call's arguments belong to the callable the call reaches
        // (`CallArgs::entering`).
        // The entered query is another value, so `q`'s own effect frame
        // stands around it to take its reads as `q`'s.
        if let WitnessAttachment::Symbol(sid) = q.attachment {
            if let Some(entered) = q.entering(bag, *sid) {
                state.push_effect(Some(q));
                let v = self.answered(bag, &entered, state);
                state.pop_effect(Some(q));
                state.answered_beneath(&v);
                return Read::of(v);
            }
        }
        // A place no call enters is the same whoever's call asks of it.
        if let Some(out) = q.leaving_call(Some(bag)) {
            state.push_effect(Some(q));
            let v = self.answered(bag, &out, state);
            state.pop_effect(Some(q));
            state.answered_beneath(&v);
            return Read::of(v);
        }
        let v = self.answered(bag, q, state);
        state.answered_beneath(&v);
        Read::of(v)
    }

    /// `q`'s answer with the right sides it IS typed. A frame types its own
    /// (`force_top`); an answer remembered while a system it read was open
    /// had that system's value put in since, and may be one now.
    fn answered(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState) -> std::sync::Arc<ReducedValue> {
        let v = crate::util::stack::with_stack_headroom(|| self.query_rec_on_stack(bag, q, state));
        match v.as_type() {
            Some(t) if lazy_at_top(t) => std::sync::Arc::new(ReducedValue::Type(self.force_top(bag, q.context, state, t.clone()))),
            _ => v,
        }
    }

    fn query_rec_on_stack(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
    ) -> std::sync::Arc<ReducedValue> {
        if matches!(q.attachment, WitnessAttachment::Expr(_)) {
            TOUCHED_EXPR.with(|c| c.set(true));
        }
        // The query's budget ran out: every frame still open answers what
        // it has, and no frame opens. Marked as the depth cap marks, so no
        // frame above is remembered past the query; the query's own answer
        // is opened where it is made (`QueryState::cut_short`).
        if crate::util::query_budget::spent().is_some() {
            return state.answers_cut(q);
        }
        let key = visited_key(bag, q);
        if let Some(v) = self.answer_round(bag, q, &key, state) {
            return v;
        }
        let path_key = state.path_key(&key, q);
        let memo_key = (key.clone(), q.keyed().args_key());
        // Memo hit: this key was fully resolved earlier in THIS query. A
        // question the cycle guard meets on the path is that frame's
        // recurrence whatever a memo holds for it (`QueryState::on_path`).
        let pointed_memo_key = at_its_point(&key, q).map(|k| (k, memo_key.1.clone()));
        let held = state.remembered(&memo_key).map(|e| (e, &memo_key)).or_else(|| {
            let k = pointed_memo_key.as_ref()?;
            state.remembered(k).map(|e| (e, k))
        });
        let by_reads = if held.is_none() { state.answered_by_reads(&key, q) } else { None };
        let held = held.or_else(|| by_reads.as_ref().and_then(|k| state.remembered(k).map(|e| (e, k))));
        if let Some(((cached, effect, taint, node), held_at)) = held.filter(|((v, ..), _)| !state.on_path(&path_key) && !owes_a_type(&key, v)) {
            let (cached, effect, taint) = (std::sync::Arc::clone(cached), std::sync::Arc::clone(effect), *taint);
            let short_hit = state.short_keys.contains(held_at);
            // Kept past the frame it was made in, and read by one above: an
            // answer of the system above from here on.
            let kept = state.kept_inside.holds(held_at).then(|| held_at.clone());
            crate::util::query_budget::reuse(node.as_ref());
            state.replay_hit(Some(q), &effect, taint);
            for solved in kept.map(|key| state.kept_inside.take_with(&key)).unwrap_or_default() {
                state.solved_inside.file(taint, solved);
            }
            if short_hit {
                state.short = true;
            }
            return cached;
        }
        if let Some(found) = state.earlier_by_reads(&key, q) {
            crate::util::ghost_stats::count("edge_memo.read_keyed_hit");
            crate::util::query_budget::reuse(found.paid.node().as_ref());
            state.replay_hit(Some(q), &found.effect, Taint::CLEAN);
            return found.value;
        }
        let fold_key = match fold_memo_probe(bag, q, &key, state) {
            Ok(cached) => {
                return cached;
            }
            Err(fold_key) => fold_key,
        };
        // What the memo holds may have ended the lane this walk is on.
        if crate::util::query_budget::spent().is_some() {
            return state.answers_cut(q);
        }
        let cost_frame = crate::util::query_budget::open_frame();
        let cuts_before = crate::util::query_budget::cuts();
        // A cut closing at an open join is a loop's recurrence on itself
        // (`docs/adr/cfg-tier.md` §Loops).
        let joined = matches!(q.attachment, WitnessAttachment::Join { .. });
        let solved_mark = state.solved_inside.mark();
        let framed = state.frame(Some(q), |s| &mut s.visited, &path_key, |state, pos| {
            let afresh = q.keyed().args.of_a_call().is_none();
            match q.keyed().args.types_key(true).filter(|_| !afresh) {
                Some(t) => drop(state.asked_with.insert(pos, t)),
                None => state.asked_afresh.push(pos),
            }
            let beside = path_key != key;
            if beside {
                state.beside.entry(key.clone()).or_default().push(pos);
            }
            let marked = (afresh && !q.attachment.answers_a_return()).then(|| state.dispatches.afresh()).flatten();
            let beneath_mark = state.beneath.len();
            state.beneath.push(Vec::new());
            state.solved_marks.insert(pos, solved_mark);
            if joined {
                state.open_joins.push(pos);
            }
            let head = matches!(q.attachment, WitnessAttachment::Join { role: super::types::JoinRole::Head | super::types::JoinRole::HeadDefined, .. });
            state.open_heads += u32::from(head);
            // Only a frame that opens reads its witnesses: a memo hit, or a
            // question that closes on a frame already open, reads none.
            if crate::util::ghost_stats::enabled() {
                count_hops(bag, q);
            }
            crate::util::query_budget::charge_work(frame_window(bag, q).map_or_else(|| bag.witness_count(&q.attachment), |live| live.len()) as u64);
            #[cfg(test)]
            QUERY_REC_BODIES.with(|c| c.set(c.get() + 1));
            // Until the frame's system is solved: the calls that solve
            // dispatches come back round to it as its body's do.
            let entered = state.enter_callable(bag, q, &key, pos);
            let walked = state.walks_callable(q);
            let _asked = state.trail.asks(&key, q);
            let body = match q.attachment.asks_effects() {
                true => self.ends_rounds(bag, q, &key, pos, state),
                false => named_past_few(self.query_rec_body(bag, q, pos, state)),
            };
            let result = match self.apply_brand_overlays(bag, q, body, state) {
                ReducedValue::None => no_answer(q),
                v => v,
            };
            // A question that opened a slot types the right side it read; a
            // forcing one types every right side in its answer, inside this
            // frame, so one that reaches the frame again closes here.
            let result = match result {
                ReducedValue::Type(t) if q.forcing() => ReducedValue::Type(self.force_all(bag, q.context, state, t)),
                ReducedValue::Type(t) => ReducedValue::Type(self.force_top(bag, q.context, state, t)),
                v => v,
            };
            let result = self.pass_round_loop(bag, q, pos, result, state);
            // A frame whose value was held by name beneath it (its own
            // cycle, a join's arms chased round it) closes over the name:
            // each hold is a back-reference to the answer.
            let result = state.read_settled(result, q);
            // The frame keeps its name while its system is solved: a call
            // the solve dispatches that reaches this frame again names it,
            // a term of its own system, not a frame open above.
            // A callable's frame whose value holds a frame open above is a
            // call on that frame's cycle: it answers its own name, an
            // unknown of the outer system, rather than inlining its body into
            // every call that reaches it (a ring of N subs each calling the
            // next C times otherwise unions ~N·C pending arms per call).
            // Only a callable's frame: a variable's or place's frame named
            // here splits a recursion entered with other binders into two
            // (`loop_in_recursion` answers two μs, the inner one lossy).
            // One that answers an unknown as it stands is that unknown's: a
            // second name for it is an equation more, and what is hoped of
            // the first is lost on the way (a hint is no part of a value).
            let mut name = state.frame_names.get(&pos).copied().or_else(|| match &result {
                ReducedValue::Type(InferredType::Pending { pass }) if super::solver::engine::is_unknown(*pass) => None,
                // The unknowns a round call's arguments are held by are of its
                // system, so its frame is named whatever it answers.
                ReducedValue::Type(t) => (q.attachment.answers_a_return()
                    && (q.keyed().args.round().is_some() || super::solver::engine::holds_frame_open_above(u32::MAX, t)))
                .then(|| state.frame_name(pos)),
                ReducedValue::Effects(_) | ReducedValue::None => None,
            });
            let mut result = result;
            let result = loop {
                result = match name.take() {
                    Some(name) => {
                        if let Some(made) = walked {
                            state.dispatches.name(made, name);
                        }
                        let result = state.solve_frame_system(self, bag, name, result, q, false, frame_name(bag, q)).unwrap_or_else(|v| v);
                        state.unname_frame(pos);
                        // A frame set aside for an outer system answers its own
                        // name, which that system closes.
                        let closed = state.close_named(name, &Closing::of(q), |state| Some(match super::solver::engine::is_deferred(name) {
                            true => result,
                            false => state.close_pass(bag, name, result, q),
                        }));
                        closed.unwrap_or_else(|| no_answer(q))
                    }
                    None => result,
                };
                // A solved system carries lazy right sides as terms, so its
                // answer, or a hold it settled, may be one at its top: typed here,
                // once every frame it named is closed, as any slot read is.
                result = match result {
                    ReducedValue::Type(t) if q.forcing() => ReducedValue::Type(self.force_all(bag, q.context, state, t)),
                    ReducedValue::Type(t) => ReducedValue::Type(self.force_top(bag, q.context, state, t)),
                    v => v,
                };
                // The frame's cycle closing is what shows a member nobody wrote.
                result = match never_written(q, &result) {
                    true => self.unstated_value(bag, q, pos, state, ReducedValue::None),
                    false => result,
                };
                // Typing what was left may come back round to this frame, still
                // on the path: its answer is a system again, solved like the
                // first, or the name it was handed leaves with it.
                name = state.frame_names.get(&pos).copied();
                if name.is_none() {
                    break result;
                }
            };
            state.settle_invocant_read(q, &result);
            state.beneath.truncate(beneath_mark + 1);
            let beneath = state.beneath.pop().unwrap_or_default();
            crate::util::query_budget::charge_bytes(answer_bytes(&result, &beneath));
            if joined {
                state.open_joins.pop();
            }
            state.open_heads -= u32::from(head);
            state.solved_marks.remove(&pos);
            state.leave_callable(entered);
            if beside {
                state.beside.get_mut(&key).expect("filed on entry").pop();
            }
            if afresh {
                state.asked_afresh.pop();
            } else {
                state.asked_with.remove(&pos);
            }
            if let Some(made) = marked {
                state.dispatches.leave(made);
            }
            if let Some(made) = walked {
                state.dispatches.leave(made);
            }
            std::sync::Arc::new(result)
        });
        let Framed { value: result, serial, effect, taint, cut, short } = match framed {
            Ok(framed) => framed,
            Err(at) => {
                // The question is its own recurrence here: no answer of
                // its own to score the audited one against.
                if fold_key.as_ref().is_some_and(|pending| pending.audited.is_some()) {
                    crate::util::ghost_stats::count("read_audit.on_path");
                }
                if state.open_joins.iter().any(|&j| j > at) {
                    state.recurs_at.insert(at);
                }
                // How a callable ends is a set, and the answer is its least
                // fixed point: on the path it is assumed to end as the
                // rounds so far say, none at first (`ends_rounds`). What the
                // frames between computed under the assumption is forgotten
                // when it closes (`forget_assumed`).
                if q.attachment.asks_effects() {
                    return std::sync::Arc::new(ReducedValue::Effects(state.ends_so_far.met(key.clone())));
                }
                // Every other cycle is a value being solved — a callable
                // calling itself, a loop's join reached from its own arm, a
                // place read inside its own write's right-hand side (`$n->{t}
                // = $n` holds the reference it writes into) — and answers the
                // frame's name: what holds it holds the frame's value, which
                // the frame closes over when it answers, and what reads into
                // it reads nothing, as from any value not yet known (a loop
                // head's equation then says what a read adds,
                // `close_recurring`).
                let args = q.keyed().args;
                if args.of_a_call().is_some() && !state.asked_the_same(at, q) {
                    match state.entered_with.get(&at).and_then(|e| e.passed.clone()) {
                        Some((walked, true)) if args.whole() => state.reads_walk(at, WalkRead::Frame { walked, passed: args.passed_values() }),
                        _ => state.assume_cut_at(at),
                    }
                }
                let name = state.frame_name(at);
                return std::sync::Arc::new(ReducedValue::Type(InferredType::pending(name)));
            }
        };
        if taint == Taint::PATH && q.attachment.answers_a_return() {
            let into = (cut, state.path_frames[cut as usize]);
            state.came_back.insert(body_key(bag, q, &key), into);
            state.closed_into.insert(serial, into);
        }
        // A frame a budget cut in what its asker had left stopped where
        // that leftover ran out, which turns on what the asker asked first:
        // it is asked again on a lane of its own, innermost first since each
        // frame meets this on its way out, and that lane files it under the
        // limits (`on_own_lane`). The frames above are spent by its charge
        // and are cut, and asked again, in turn, each lane finding the ones
        // beneath it filed. Whether a frame is asked again is never read off
        // its asker's walk (what it named, what closed above it): that turns
        // on the path, and so would the answers.
        let lane_owner = state.whole_query && state.meter_root && state.path_len == 1;
        let cut_here = crate::util::query_budget::cuts() != cuts_before;
        // What it is passed is an unknown of this query: no question a lane,
        // a query of its own, could answer.
        let passes_unsolved = cut_here && (q.keyed().args.iter().any(InferredType::names_a_pass) || q.keyed().receiver.as_ref().is_some_and(InferredType::names_a_pass));
        let mut re_asked = false;
        let (result, effect) = match fold_key.as_ref() {
            Some(pending) if cut_here && !lane_owner && !passes_unsolved => match self.answer_on_own_lane(bag, q, &pending.stamp, cost_key(&("own_lane", &memo_key))) {
                Some((fresh, fresh_effect)) => {
                    state.replay(Some(q), &fresh_effect);
                    re_asked = true;
                    (fresh, fresh_effect)
                }
                None => (result, effect),
            },
            _ => (result, effect),
        };
        // A cut whole query answers opened, and opening it is part of the
        // walk whose node a hit on the filed answer charges.
        let own_cut = lane_owner && cut_here;
        let result = match own_cut {
            true => std::sync::Arc::new(opened(q, (*result).clone())),
            false => result,
        };
        let walk = if taint == Taint::CLEAN { crate::util::query_budget::Walk::Whole } else { crate::util::query_budget::Walk::Assumed };
        let node = cost_frame.close(cost_key(&memo_key), walk);
        let paid = Paid::of(node.clone());
        // The own lane filed the answer under its own walk.
        let fold_key = fold_key.filter(|_| !re_asked);
        // A cycle closed at this frame or beneath it is part of this key's
        // own answer: a fresh query of the key cuts in the same place.
        state.promote_solved(taint, solved_mark, &paid, short, class_order(q));
        if let Some(pending) = fold_key.as_ref().filter(|pending| pending.audited.is_some()) {
            pending.audit(q, &result, &state.settled(&effect), taint == Taint::CLEAN);
        }
        // A key holds the point only for a temporal attachment. An answer
        // that read the point anyway is that point's: filed under the key
        // holding it (`at_its_point`), never where every point finds it.
        let pointed = effect.reads.contains(super::Binders::POINT).then(|| at_its_point(&key, q)).flatten();
        let memo_key = match pointed {
            Some(at) => {
                crate::util::ghost_stats::count("memo.filed_at_point");
                (at, memo_key.1)
            }
            None => memo_key,
        };
        let fold_key = fold_key.map(|mut pending| {
            pending.fk.0 .4 = memo_key.0 .4;
            pending
        });
        // An answer made on an assumption is no one's once the frame it
        // assumed of closes (`forget_assumed`).
        match (fold_key.filter(|_| !effect.assumes_outright()), taint) {
            // An answer that names a pass is the pass's until it closes:
            // nothing outlives the query holding a name.
            (Some(fold_key), Taint::PATH) if cut != Taint::TRUNCATED && !short && matches!(&*result, ReducedValue::Type(t) if t.names_a_pass()) => {
                state.kept_inside.forget(&memo_key);
                state.file_solved(cut, solved_mark, paid, fold_key, &result, &effect, Some(memo_key.clone()))
            }
            (Some(_), _) if matches!(&*result, ReducedValue::Type(t) if t.names_a_pass()) => {}
            (Some(fk), _) if own_cut && !crate::util::query_budget::lane_ended() => fold_memo_store(fk, &result, &state.settled(&effect), Paid { cut_under: Some(crate::util::query_budget::limits()), ..paid }),
            // A frame the budget stopped with nothing asked beneath it carries
            // no mark of it, and is no whole answer either.
            (Some(_), _) if cut_here => {}
            (Some(fk), Taint::CLEAN) => fold_memo_store(fk, &result, &state.settled(&effect), paid),
            (Some(fold_key), Taint::PATH) if cut != Taint::TRUNCATED && !short => {
                state.file_solved(cut, solved_mark, paid, fold_key, &result, &effect, None)
            }
            _ => {}
        }
        if short {
            state.short_keys.insert(memo_key.clone());
        }
        // Cache the off-path resolution. The query depends only on
        // `(bag, attachment, receiver-class, arity)` (all in `key`) plus
        // the static context, which is fixed for one top-level query.
        state.assumed.extend(effect.ends_with().map(|(of, how)| AssumedBy { until: of, of, how, entry: CutEntry::Memo(memo_key.clone()) }));
        state.note_holder(&result, || Holder::Answer(memo_key.clone()), || frame_name(bag, q));
        let stored = state.remembered_taint(taint, cut, CutEntry::Memo(memo_key.clone()));
        state.file_by_reads(&memo_key, q, &effect);
        state.memo.insert(memo_key, (std::sync::Arc::clone(&result), effect, stored, node));
        result
    }

    /// How the callable `q` asks about ends, asked again while a callable the
    /// walk met on its own path turned out to end in more ways than it was
    /// assumed to: a later way can hang on an earlier one (`f(); exit` exits
    /// only once `f` comes back). The outermost callable of the cycle asks
    /// for all of them, so a cycle nested in it adds no rounds of its own,
    /// and each round adds a way to some callable, three bits at most.
    fn ends_rounds(&self, bag: &WitnessBag, q: &ReducerQuery, key: &VisitedKey, pos: u32, state: &mut QueryState) -> ReducedValue {
        let key = key.clone();
        let mark = state.ends_so_far.order.len();
        let outer_grew = std::mem::take(&mut state.ends_so_far.grew);
        state.ends_so_far.open.push(state.path_frames[pos as usize]);
        let answer = loop {
            let answer = self.query_rec_body(bag, q, pos, state);
            match &answer {
                ReducedValue::Effects(ends) => state.ends_so_far.answered(&key, *ends),
                ReducedValue::Type(_) | ReducedValue::None => {}
            }
            if state.stands_on_open_ends() || !state.ends_so_far.grew {
                break answer;
            }
            state.ends_so_far.grew = false;
            state.forget_assumed(pos, Some(class_order(q)));
            state.forget_solved_since(pos);
        };
        let nested = state.stands_on_open_ends();
        state.ends_so_far.open.pop();
        if !nested {
            state.ends_so_far.close(mark);
        }
        state.ends_so_far.grew |= outer_grew;
        answer
    }

    /// `q`, a callable's answer, where it comes back round to a call of the
    /// same callable: the frame open above answers it only where the body was
    /// walked there for arguments that take in these (`Solver/OtherArgs.lean`,
    /// `round_sound`), and a call that counts none (`f(@y)`) passes anything.
    /// For others it reads the callee's *round call*, asked once and read by
    /// every such call beneath it, whose arguments are unknowns: what each of
    /// those calls passes (`joined_sound`). A call that counts its arguments
    /// otherwise, or wants another thing of the answer, is one of them: its
    /// body is the one being walked, and walked again it would read that
    /// call's variables (`body_key`). `None`: `q` is no such call, or the
    /// frame above answers it.
    fn answer_round(&self, bag: &WitnessBag, q: &ReducerQuery, key: &VisitedKey, state: &mut QueryState) -> Option<std::sync::Arc<ReducedValue>> {
        let args = q.keyed().args;
        if args.round().is_some() || !q.attachment.answers_a_return() {
            return None;
        }
        let order = class_order(q);
        let on_this = args.passed_values();
        // A round stands for every call that comes back, on any object.
        let passed = on_this.clone().on_any();
        let round_key = round_key(bag, q, key);
        let afresh = state.asked_afresh.last().copied();
        let solving = passed.being_solved();
        let body = body_key(bag, q, key);
        let beneath = |at: u32| solving || afresh.is_none_or(|f| at > f);
        let open: Vec<(u32, usize)> = state.rounds_open.get(&round_key).into_iter().flatten().copied().filter(|(_, r)| beneath(state.rounds.0[*r].at)).collect();
        let open = &open[..];
        if let Some((round, v)) = state.rounds.read(open, &passed, args.whole(), order) {
            q.read(super::Binders::ARGS);
            let at = state.rounds.0[round].at;
            state.close_cut_at(at);
            state.owe_cut_at(at, Some(q));
            state.reads_round(at, round, &on_this);
            return Some(std::sync::Arc::new(ReducedValue::Type(v)));
        }
        let bodies: Vec<u32> = state.bodies_open.get(&body).into_iter().flatten().copied().filter(|&at| beneath(at)).collect();
        // Where the body of a call still being solved is part of the
        // recursion, it is walked once for every such call, not once for each.
        // Any other call that no open body was entered as is asked for itself.
        let mut its_own = bodies.iter().filter_map(|at| Some((*at, state.entered_with.get(at).filter(|e| e.on == key.2)?)));
        if its_own.clone().any(|(_, e)| e.passed.as_ref().map_or(!solving, |(with, whole)| (*with == on_this && *whole == args.whole()) || (solving && takes_in(with, *whole, &on_this, args.whole(), order)))) {
            return None;
        }
        let of_another = || solving.then(|| bodies.first().copied().or_else(|| state.came_back_to(&body))).flatten();
        let at = its_own.next().map(|(at, _)| at).or_else(of_another)?;
        q.read(super::Binders::ARGS);
        let with = state.frame_name(at);
        state.close_cut_at(at);
        state.owe_cut_at(at, Some(q));
        let asked_before = state.rounds_met_for(&round_key, &on_this, args.whole(), order);
        if let Some((round, v)) = state.rounds.read(&asked_before, &passed, args.whole(), order) {
            let v = match v {
                InferredType::Pending { pass, .. } => {
                    let RoundMet { answer, effect, .. } = state.rounds_met[&round_key][pass as usize].clone();
                    state.replay(Some(q), &effect);
                    answer
                }
                v => v,
            };
            state.reads_round(at, round, &on_this);
            return Some(std::sync::Arc::new(state.read_settled(ReducedValue::Type(v), q)));
        }
        crate::util::ghost_stats::count("args.round_call.path");
        // One still open above counts too: a body that passes one argument
        // more each time never comes back to be met.
        let asked = [open, &asked_before].concat();
        let (passed, whole) = state.rounds.widened(&asked, passed, args.whole(), order);
        let held = state.round_call(&passed, whole, key.2.is_none(), with);
        // Counted as it passes them, not as the call that came back round
        // counts: a test of `@_` is decided by the count.
        let count = ArgCount::of_call(passed.places(), whole);
        let asked = q.whole().whole_as(q).same_call(held, count);
        let round = state.rounds.0.len() - 1;
        state.reads_round(at, round, &on_this);
        state.push_effect(Some(q));
        let v = self.query_rec(bag, &asked, state).filed();
        let effect = state.pop_effect(Some(q));
        match &*v {
            ReducedValue::Type(t) => {
                let met = RoundMet { round, answer: t.clone(), effect, of: (at, state.path_frames[at as usize]) };
                state.rounds_met.entry(round_key).or_default().push(met);
            }
            ReducedValue::Effects(_) | ReducedValue::None => {}
        }
        Some(v)
    }

    /// A frame a loop's recurrence ran through from inside the loop (a read
    /// in the body that a later write there depends on) is solved with its
    /// group (`pass_rounds`).
    fn pass_round_loop(&self, bag: &WitnessBag, q: &ReducerQuery, pos: u32, first: ReducedValue, state: &mut QueryState) -> ReducedValue {
        if !state.recurs_at.remove(&pos) {
            return first;
        }
        // The rounds' own frame is a large one, and each round re-enters
        // the chase beneath it.
        crate::util::stack::with_stack_headroom(|| self.pass_rounds(bag, q, pos, first, state))
    }

    /// A frame that recurred: its body chased once is its equation, and the
    /// solver takes the system whole, with no rounds and no depth bound. A
    /// system the solver cannot take answers the top (counted under
    /// `solver.frame.fallback.*`): nothing is guessed in rounds.
    fn pass_rounds(&self, bag: &WitnessBag, q: &ReducerQuery, pos: u32, first: ReducedValue, state: &mut QueryState) -> ReducedValue {
        let Some(name) = state.frame_names.get(&pos).copied() else { return first };
        match state.solve_frame_system(self, bag, name, first, q, true, frame_name(bag, q)) {
            Ok(solved) => solved,
            Err(body) => bailed(name, body, class_order(q)),
        }
    }

    fn query_rec_body(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        pos: u32,
        state: &mut QueryState,
    ) -> ReducedValue {
        if let WitnessAttachment::RightSides(sides) = q.attachment {
            return ReducedValue::Type(match sides.parts() {
                super::Parts::One(l) => self.force_one(bag, q.context, state, l),
                super::Parts::Both(low, high) => {
                    let (low, high) = (self.right_sides(bag, q.context, state, low), self.right_sides(bag, q.context, state, high));
                    crate::model::file_analysis::join_step(&low, &high, class_order(q))
                }
            });
        }
        if let WitnessAttachment::WrittenAsCalled { slot, callable, every } = q.attachment {
            return self.writes_as_called(bag, q, state, slot, *callable, *every).map_or(ReducedValue::None, ReducedValue::Type);
        }
        if let WitnessAttachment::Member { owner, name, aspect: MemberAspect::Beneath(off), .. } = q.attachment {
            return self.beneath(bag, q, state, owner, name, *off);
        }
        if let Some(v) = self.own_row(bag, q, state) {
            return self.settled(bag, q, pos, state, v);
        }
        match self.stated_value(bag, q, pos, state) {
            ReducedValue::Type(t) if q.attachment.is_stored_place(member_spaces(q), q.context.map_or(|_| None, |c| c.variable_holds)) => {
                ReducedValue::Type(super::read_from_store(t, class_order(q)))
            }
            // A body that may have run before the read (a closure, a call
            // handed the variable) may have written the place: every read
            // of it joins what that leaves, a loop's own reads included.
            ReducedValue::Type(t) if matches!(q.attachment, WitnessAttachment::Place(_)) && bag.may_be(q.attachment).next().is_some() => {
                match self.join_may_be(bag, q, Some(t), state) {
                    Some(t) => ReducedValue::Type(t),
                    None => ReducedValue::None,
                }
            }
            v => v,
        }
    }

    /// What method `name` of `class` returns with `off` of the callables that
    /// run in its place taken off: what the next one returns, handed the
    /// method beneath it, the object and the call's arguments, else what the
    /// method as declared does.
    fn beneath(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, class: &str, name: &str, off: u32) -> ReducedValue {
        let Some(ctx) = q.context else { return ReducedValue::None };
        if ctx.index.holds_exits() {
            return ReducedValue::Type(hold_asked(question_of(q.attachment, q), q, None));
        }
        let wrappers = wrappers_of(bag, ctx, class, name);
        let Some((package, nth)) = wrappers.get(off as usize) else {
            let declared = Called::unwrapped(WitnessAttachment::returns_of(class, name));
            let sub_q = q.derive(declared.attachment()).with_values_handed(q.receiver().clone(), q.args().clone());
            return (*self.query_rec(bag, &sub_q, state).filed()).clone();
        };
        let runs = Called::unwrapped(WitnessAttachment::returns_of(package.clone(), crate::model::conventions::wrapper_name(name, *nth)));
        let original = InferredType::CodeRef { return_edge: Some(crate::model::file_analysis::Returns::At(WitnessAttachment::beneath(class, name, off + 1))) };
        let passed = q.args().passed_values();
        let object = passed.object().cloned().or_else(|| q.receiver().clone()).unwrap_or(InferredType::Unknown);
        let args = passed.on_any().after(object).after(original);
        let arity = match q.arity_hint() {
            ArgCount::NoCall => ArgCount::AtLeast(0),
            count => count,
        };
        let arity = arity.with_object(true).with_object(true);
        let sub_q = q.calling(&runs, args, arity).with_receiver(None);
        (*self.query_rec(bag, &sub_q, state).filed()).clone()
    }

    /// What this file says of the callable `q` asks, read off its stored row
    /// as another file reads it: the body is walked once for each way it is
    /// asked, with its receiver and arguments left open, and each call puts
    /// its own in. `None` where the body is to be walked in place: it is no
    /// callable another file could name, or its row says nothing.
    fn own_row(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState) -> Option<ReducedValue> {
        if !q.attachment.answers_a_return() {
            return None;
        }
        let ctx = q.context?;
        let idx = ctx.index.answering()?;
        let named = match q.attachment {
            WitnessAttachment::Symbol(sid) => named_by(bag, *sid, callable_key(ctx, *sid)?)?,
            // Under another class the member is an ancestor's or a plugin's.
            WitnessAttachment::Member { owner, .. } => {
                let of_owner = |s: &SymbolId| ctx.symbols.get(s.0 as usize).is_some_and(|s| s.package.as_ref() == Some(owner));
                subs_named(bag, q.attachment).any(|s| of_owner(&s)).then(|| q.attachment.clone())?
            }
            _ => return None,
        };
        let ladder = ClassLadder::of(&named)?;
        let asked = ladder.keep_arity(q.derive(&named)).with_values_handed(q.keyed().receiver.clone(), q.keyed().args.clone());
        let key = stored::key_of(&asked, &ladder)?;
        let file = ctx.file?;
        let equations = ctx.equations?;
        // The index's rows are of the copy it holds. An edited buffer is
        // another bag: its rows are its own, and go with the scope.
        let indexed = indexed_copy(idx, file).filter(|c| c.analysis.equations_stamp() == Some(equations.stamp));
        let row = match &indexed {
            Some(cached) if idx.reserve_stored_row(&cached.path, equations.stamp, &key) => {
                let full = idx.bag_present(cached);
                let row = self.residual_row(&full.witnesses, &full.bag_context(None), &asked, &ladder);
                idx.record_stored_row(&cached.path, equations.stamp, &key, row.clone());
                std::sync::Arc::new(row)
            }
            Some(cached) => idx.stored_row(&cached.path, equations.stamp, &key)?,
            None => stored::scoped_row(bag.id(), key, || self.residual_row(bag, ctx, &asked, &ladder))?,
        };
        crate::util::ghost_stats::count("own.row_read");
        let answer = self.read_row(bag, &asked, state, &row);
        // Which row was read turns on how it was asked, and `asked` stands in
        // no frame of its own that would say so.
        q.read(asked.take_reads().union(super::Binders::DEMAND));
        let answer = answer?;
        // Enrichment may have told this copy what the row's does not know.
        (answer != ReducedValue::None || indexed.is_none() || !equations.added_to).then_some(answer)
    }

    /// What the attachment's own facts fold to, before a stored place's
    /// read opens it.
    fn stated_value(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        pos: u32,
        state: &mut QueryState,
    ) -> ReducedValue {
        // An expression that states it does not complete (a local jump, a
        // builtin that dies) has the value of one that never comes back,
        // whatever else it would type to.
        if matches!(q.attachment, WitnessAttachment::Expr(_)) && stated_never_completes(bag, q.attachment) {
            return ReducedValue::Type(InferredType::Never);
        }
        // A read whose latest write unbound the name raises: the path it is
        // on never comes back, so it has a slot's one `Never`.
        if unbound_at(bag, q) {
            return ReducedValue::Type(InferredType::Never);
        }
        let materialized = self.materialize(bag, q, state);
        let v = self.reduce_materialized(&materialized, q);
        let v = self.opened_by_escapes(bag, q, state, &materialized, v);

        // An arm that came back untyped (a return arm, a member's write) is
        // an arm of the value like any other: what the typed arms fold to
        // stays open beside it (`X|…`, the join with `Unknown`). An `Undef` that flowed in says only that
        // the value may be absent, so beside it it is no answer to what the
        // value is. One stated here (a guard's) stands where the read sees
        // it, and a declared bound still caps what is left.
        let untyped_arm = materialized
            .iter()
            .any(|w| matches!(&w.payload, WitnessPayload::Fact { family, .. } if family == super::tags::FACT_UNTYPED_ARM));
        let v = match v {
            ReducedValue::Type(InferredType::Undef)
                if untyped_arm
                    && !bag.iter_attachment(q.attachment).any(|w| {
                        matches!(&w.payload, WitnessPayload::InferredType(t) if t.handed_on().is_undef())
                            && q.point().is_none_or(|p| p.reaches(w.span.start))
                    }) =>
            {
                ReducedValue::None
            }
            // A place's arms are its writes, and which write a read sees is
            // the window's to say; the flow joins already keep what an
            // untyped path leaves open there.
            // Every typed arm leaving says nothing of the untyped one,
            // which may come back with any value.
            ReducedValue::Type(InferredType::Never) if untyped_arm && !q.attachment.is_temporal() => ReducedValue::None,
            ReducedValue::Type(t) if untyped_arm && !q.attachment.is_temporal() => {
                ReducedValue::Type(crate::model::file_analysis::join(&t, &InferredType::Unknown, class_order(q)))
            }
            v => v,
        };
        let v = self.cap_by_bound(bag, q, state, &materialized, v);
        let v = self.meet_uses(bag, q, state, v);
        // A callable whose every arm leaves, a place written only by such
        // expressions: nothing overrides it further up, and the chase reads
        // it as the bottom it is. What an asker outside hears is
        // `query_effect`'s to say (`keeps_never`).
        if never_written(q, &v) {
            return self.unstated_value(bag, q, pos, state, ReducedValue::None);
        }
        self.settled(bag, q, pos, state, v)
    }

    /// `v`, what the attachment's own facts say, where that settles it; else
    /// what its class's other files and parents answer.
    fn settled(&self, bag: &WitnessBag, q: &ReducerQuery, pos: u32, state: &mut QueryState, v: ReducedValue) -> ReducedValue {
        if matches!(&v, ReducedValue::Type(InferredType::Never)) {
            return v;
        }
        if v != ReducedValue::None && ClassLadder::of(q.attachment).as_ref().is_none_or(|l| l.settles(&v)) {
            return v;
        }
        self.unstated_value(bag, q, pos, state, v)
    }

    /// What answers for an attachment whose own facts settle nothing (`v` is
    /// what they do say).
    fn unstated_value(&self, bag: &WitnessBag, q: &ReducerQuery, pos: u32, state: &mut QueryState, v: ReducedValue) -> ReducedValue {
        let ladder = ClassLadder::of(q.attachment);
        // The class-keyed fallback for an attachment the local bag couldn't
        // answer (or, for a stored member, couldn't type) — `Member{C, m}`
        // of either aspect, `TypeName(T)`: one ladder (`ClassLadder`,
        // `class_fallback`) for both: the class's other
        // files, its ancestry, and plugin-namespace bridges declared
        // elsewhere.
        //
        // Budget gate for EVERY cross-file hop below (candidates, ancestry,
        // bridges). The local reducers above have already run, so a spent
        // walk still answers from what this bag knows and only stops
        // CHASING. Gating the hops individually let the cheap ones through
        // and the walk kept running; one gate at the boundary is the honest
        // placement.
        if let Some(idx) = q.context.and_then(|c| c.index.answering()) {
            if !super::session::budget_available(idx) {
                state.refuse_consult();
                return v;
            }
        }
        // A member this file defines answers how it ends from its own
        // definition: a child's override that states nothing is no evidence
        // (the top), never its parent's answer.
        if let WitnessAttachment::Member { owner, space, name, aspect: MemberAspect::Effects } = q.attachment {
            if v == ReducedValue::None && defines_member_here(bag, owner, *space, name) {
                return ReducedValue::Effects(super::types::Ends::all());
            }
        }
        if let Some(ladder) = &ladder {
            // THE presence check, what this frame answers when the ladder
            // answers nothing. Nothing up the walk typed the member, but
            // this class holds it (a declaration, a write): it exists, so the
            // answer is `Unknown`, not the silence that would read as absent.
            // A read site stops at the namespace that answers
            // (`ProjectionStep::ValueHop`), so this is also what keeps a read
            // of a legal member out of the illegal namespaces. A walk the
            // cycle guard cut ABOVE this frame (`$self->{k} ||= Foo->new`
            // reached from the expression reads the member it writes) did not
            // finish, so it settles nothing: the member's value is the rest of
            // that cycle, which the frame it started from folds.
            // A write filed by key whose object is this class's is held
            // here too (`owned_slot_writes`).
            let presence = |state: &mut QueryState, v: &ReducedValue| {
                let held = !bag.for_attachment(q.attachment).is_empty() || self.slot_is_written(bag, q, state);
                (!ladder.untyped_settles && held).then(|| {
                    let complete = state.low_cut >= pos;
                    // What the local fold knew of it stands (`X | …`).
                    let open = matches!(v, ReducedValue::Type(InferredType::Open(_, _)));
                    if complete && !open { ReducedValue::Type(InferredType::Unknown) } else { v.clone() }
                })
            };
            // A residual run leaves the ladder to the reader: what this frame
            // answers when the ladder answers nothing goes with the exit, as
            // reading the file would keep it. The run walks no rung, so what
            // the check reads of the path is what it reads after the walk.
            let residual = q.context.is_some_and(|c| c.index.answering().is_none() && c.index.holds_exits()) && ladder.cross_file;
            let otherwise = residual
                .then(|| presence(state, &v))
                .flatten()
                .and_then(|r| match r {
                    ReducedValue::Type(t) => Some(t),
                    ReducedValue::Effects(_) | ReducedValue::None => None,
                });
            // Not for the question a row itself answers: whoever reads the
            // row is on this ladder already, and asks the rest. A call its
            // body makes to the same member is held like any other.
            let rows_own = residual && pos == ROOT && q.context.is_some_and(|c| c.index.row_of() == Some(q.attachment));
            if let Some(found) = (!rows_own).then(|| self.class_fallback(bag, q, state, ladder, otherwise)).flatten() {
                // An exit takes the file's own value with it (`otherwise`).
                return beside_open((!residual).then_some(&v), found, class_order(q));
            }
            if let Some(answer) = presence(state, &v) {
                return answer;
            }
            // Refused, nothing above is known to be absent, an alias's
            // target no more than a member.
            if state.open_effect().effect.refused {
                return v;
            }
        }

        // An unresolved alias IS a type of that name: the one-alias-graph
        // terminal (`ClassName(name)`), so a plain struct tag / unknown
        // class / primitive spelling resolves to itself. A template-shaped
        // terminal (`TypeName("Box<Widget>")` — an alias chain that bottomed
        // out on a template spelling) peels into the Instance flavor so
        // dispatch keys the base, same as an annot-site spelling.
        if let WitnessAttachment::TypeName(name) = q.attachment {
            return ReducedValue::Type(
                crate::model::file_analysis::ParametricType::instance_from_spelling(name)
                    .map(InferredType::Parametric)
                    .unwrap_or_else(|| InferredType::ClassName(name.as_str().into())),
            );
        }

        ReducedValue::None
    }

    /// The one rule a bound states, the same for every attachment
    /// (`docs/adr/declared-bounds.md`). The reducers fold the value as if no
    /// bound were there; what it reads as under the bound in force is a
    /// question the bound's own facts answer:
    ///
    /// - a guard's proof holding the point (`WitnessPayload::Proof`) reads
    ///   by `Evidence::read_proven`;
    /// - a slot reads as its declaration, whatever its writes put there;
    /// - a local reads the value its facts from the declaration on fold to,
    ///   by `Evidence::held_under`;
    /// - no value, or an `Unknown` one, reads as the bound, unless the
    ///   bound is set aside while a pass settles (`with_bounds_unfilled`).
    #[inline(never)]
    fn cap_by_bound(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        materialized: &[Witness],
        v: ReducedValue,
    ) -> ReducedValue {
        let Some((stated, ty, evidence, extent)) = bound_in_force(bag, q) else {
            return v;
        };
        // A point query's facts are the ones reaching it already; asked at
        // no point, a proof holds nowhere in particular, so neither it nor
        // the region it marks is the binding's value.
        let pointed = q.point().is_some();
        let proofs: Vec<crate::model::file_analysis::Span> =
            materialized.iter().filter(|w| matches!(w.payload, WitnessPayload::Proof(_))).map(|w| w.span).collect();
        let proven = pointed && !proofs.is_empty();
        let mut bound: Option<Option<InferredType>> = None;
        let mut resolve = |state: &mut QueryState| -> Option<InferredType> {
            bound.get_or_insert_with(|| self.bound_type(bag, q, state, ty).filter(InferredType::is_known)).clone()
        };
        let value = match (proven, extent) {
            (true, _) => v,
            // A slot's writes are arms no single write decides, and a write
            // in another file, a subclass or an out-of-line method is not
            // seen from here (`declared-bounds.md` §"The one rule", 2).
            (false, Extent::Slot) => {
                let Some(b) = resolve(state) else { return v };
                return ReducedValue::Type(match v {
                    ReducedValue::Type(t) => crate::model::file_analysis::written_under(&t, &b, class_order(q)),
                    ReducedValue::Effects(_) | ReducedValue::None => b,
                });
            }
            (false, Extent::Lifetime | Extent::Entry) => {
                // Only what the declaration holds counts: a fact made before
                // it is another binding's. A guess is stated at the name it is
                // of, past the write that binds it.
                let holds = |w: &Witness| (evidence.stands_in_only() || w.span.start >= stated) && !proofs.contains(&w.span);
                match materialized.iter().all(holds) {
                    true => v,
                    false => {
                        let after: Vec<Witness> = materialized.iter().filter(|w| holds(w)).cloned().collect();
                        self.reduce_materialized(&after, q)
                    }
                }
            }
        };
        let t = match value {
            ReducedValue::Type(t) if t.is_known() => t,
            ReducedValue::Type(_) | ReducedValue::None if bounds_unfilled() => return value,
            ReducedValue::Type(_) | ReducedValue::None => {
                return resolve(state).map_or(value, ReducedValue::Type);
            }
            ReducedValue::Effects(_) => return value,
        };
        let order = class_order(q);
        if proven {
            let read = evidence.read_proven(|| match resolve(state) {
                Some(b) => crate::model::file_analysis::fit(&t, &b, order),
                None => crate::model::file_analysis::Fit::Undecided,
            });
            let b = match read {
                BoundRead::Value => None,
                BoundRead::Bound | BoundRead::Both => resolve(state),
            };
            return ReducedValue::Type(match (read, b) {
                (BoundRead::Bound, Some(b)) => b,
                (BoundRead::Both, Some(b)) => t.both(&b, order).unwrap_or_else(|| crate::model::file_analysis::join(&t, &b, order)),
                _ => t,
            });
        }
        // What a reader of the row fills in may turn out unknown, or not to
        // fit: the reader reads it under the bound once it knows.
        if evidence.asks_the_value() && super::solver::engine::is_left_to_reader(&t) && q.context.is_some_and(|c| c.index.holds_exits()) {
            if let Some(b) = resolve(state) {
                let under = ReturnExpr::Under { of: Box::new(ReturnExpr::Arg(0)), bound: Box::new(ReturnExpr::Arg(1)), evidence };
                let args = super::reducers::PassedArgs::new(vec![t, b]);
                let question = super::solver::engine::Question::Stated(Box::new(under));
                return ReducedValue::Type(hold_exit(q, question, None, args, ArgCount::Exactly(2), super::reducers::Handed::NONE, None));
            }
        }
        ReducedValue::Type(evidence.held_under(t, || resolve(state), order))
    }

    /// `re`, each part only the registry can read ([`super::Seen`]) read.
    fn seen<'r>(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, re: &'r ReturnExpr) -> std::borrow::Cow<'r, ReturnExpr> {
        if !re.sees_as() {
            return std::borrow::Cow::Borrowed(re);
        }
        std::borrow::Cow::Owned(re.map_seen(&mut |part| match part {
            super::Seen::As { class, of } => self.as_class(bag, q, state, super::reducers::eval_return_expr(of, q)?, class),
            super::Seen::Filled { says, body } => {
                let says = super::reducers::eval_return_expr(says, q)?;
                Some(self.filled(bag, q, state, says, body))
            }
            super::Seen::Run { of, with } => {
                let called = super::reducers::eval_return_expr(of, q).filter(|t| !t.is_pending())?;
                let args = with.iter().map(|w| super::reducers::eval_return_expr(w, q).unwrap_or(InferredType::Unknown)).collect();
                self.call_value(bag, q, state, &called, None, super::reducers::PassedArgs::new(args), ArgCount::AtLeast(with.len() as u32), super::reducers::Handed::NONE)
            }
        }))
    }

    /// The object `t` as one of `class`, under the type arguments it is one
    /// with. `None` where nothing states them, and of a value a reader
    /// fills in.
    fn as_class(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, t: InferredType, class: &str) -> Option<InferredType> {
        if t.class_name() == Some(class) {
            return Some(t);
        }
        if t.is_pending() {
            return None;
        }
        let spaces = crate::model::file_analysis::SpaceAsk::only(super::reducers::member_spaces(q).values);
        self.read_step(bag, q, state, t, &ProjectionStep::ValueHop { member: WitnessAttachment::seen_as_member(class), spaces })
    }

    /// What a pass of a loop over the class value `t` binds, by the
    /// language's iteration protocol: a class the document names reads
    /// its type argument, any other the return of the first method chain
    /// that answers, each method asked of the previous return as its
    /// receiver (so a template's element substitutes through).
    fn iterated(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        t: &InferredType,
        part: IteratedPart,
    ) -> Option<InferredType> {
        if let InferredType::AllOf(facts) = t {
            return facts.iter().find_map(|f| self.iterated(bag, q, state, f, part));
        }
        let protocol = q.context?.iteration;
        let as_named = |named: &crate::model::conventions::IteratedClass, t: &InferredType| {
            let args = match t {
                InferredType::Parametric(crate::model::file_analysis::ParametricType::Instance { args, .. }) => args.as_slice(),
                _ => &[],
            };
            // A spelling that writes fewer arguments than the document
            // names (`iterable<Foo>`) writes the element alone, last.
            let short = args.len() <= named.element;
            match part {
                IteratedPart::Element if short => args.last().cloned(),
                IteratedPart::Element => args.get(named.element).cloned(),
                IteratedPart::Key if short => None,
                IteratedPart::Key => args.get(named.key?).cloned(),
            }
        };
        if let Some(named) = protocol.class(t.class_name()?) {
            return as_named(named, t);
        }
        // One below such a class is iterated by the arguments it states.
        for named in &protocol.classes {
            let stated = self.as_class(bag, q, state, t.clone(), &named.class).and_then(|t| as_named(named, &t));
            if let Some(stated) = stated.filter(|t| t.is_known()) {
                return Some(stated);
            }
        }
        if part == IteratedPart::Key {
            return None;
        }
        state.first_answering(&protocol.through, |state, chain| {
            chain.iter().try_fold(t.clone(), |receiver, method| {
                state.first_answering(looks_in(q, &receiver), |state, on| {
                    let next = Called::looked_up(bag, q.context, WitnessAttachment::returns_of(on.class, method.clone()));
                    let on = Some(on.receiver);
                    let sub_q = q.derive(next.attachment()).uncounted().with_receiver(self_receiver(on.clone(), q.context));
                    self.query_rec(bag, &sub_q, state).handed_on().filter(InferredType::is_known).map(|t| settle_self(state, t, sub_q.keyed().receiver.as_ref(), on.as_ref(), None, &[], class_order(q)))
                })
            })
        })
    }

    /// The uses of a place as a reference that hold at the read: past each
    /// one, the place holds only what that use takes (`UseNeeds`), so the
    /// stated value meets it. A meet after the fold, not a guard read of the
    /// operand: writes between the use and the read land first, and a part
    /// write commutes with the meet. A value the solver still holds by name
    /// meets as an aux term, never as a guess.
    ///
    /// A part of a variable (`$h->{k}`) holds what its container holds there, so
    /// its uses meet that, at the read (`WitnessBag::read_parts_as_places`): alone
    /// they would answer for it, with less. A part a guess stands in for
    /// (`$_[0]`, the object of a method) is no object the uses refuse: they were
    /// made of a value nothing typed, as a guard's test is (`bound_stood_in`).
    fn meet_uses(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, v: ReducedValue) -> ReducedValue {
        if !bag.has_uses() {
            return v;
        }
        let (of, at) = match q.attachment {
            read @ WitnessAttachment::Expr(span) => match bag.part_read(read) {
                Some(place) => (place, span.start),
                None => return v,
            },
            WitnessAttachment::Place(p) if !p.is_variable() && v == ReducedValue::None => return v,
            place if place.is_temporal() => match q.point() {
                Some(point) => (place, point.at),
                None => return v,
            },
            _ => return v,
        };
        let uses = bag.uses_holding(&WitnessAttachment::Uses(Box::new(of.clone())), at);
        if uses.is_empty() {
            return v;
        }
        let met = meet_all(&uses, q, v.clone());
        match (&met, v) {
            (ReducedValue::Type(m), ReducedValue::Type(held)) if m.is_never() && !held.is_never() => {
                let place_q = q.derive(of).at(Some(ReadPoint::position(at)));
                match self.bound_stood_in(bag, &place_q, state, at, Some(held)) {
                    Some(_) => met,
                    None => meet_all(&uses, q, ReducedValue::None),
                }
            }
            _ => met,
        }
    }

    /// A guard's operand `base_t`, as the guard tests it: where the bound on
    /// the guarded attachment only stands in for a value nothing supplied
    /// (`Evidence::stands_in_only`) and the operand holds just that, the
    /// guard tests no value, never the assumption. A join's arm (`ref $c eq
    /// 'CODE' or die`) guards the place the join is of, at `site`.
    fn bound_stood_in(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, site: Point, base_t: Option<InferredType>) -> Option<InferredType> {
        let t = base_t?;
        let (place, of_place);
        let q = match q.attachment {
            WitnessAttachment::Join { place: of, .. } => {
                place = WitnessAttachment::Place(of.clone());
                of_place = q.derive(&place).at(Some(ReadPoint::position(site)));
                &of_place
            }
            _ => q,
        };
        let stood = match bound_entered(bag, q) {
            Some((_, ty, evidence, _)) => evidence.stands_in_only().then(|| self.bound_type(bag, q, state, ty)).flatten(),
            None => self.part_stood_in(bag, q, state),
        };
        match stood {
            Some(b) if b == t => None,
            _ => Some(t),
        }
    }

    /// What stands in for a part of a variable (`$_[0]`): the part, read
    /// off the stand-in bound on the variable itself. A part of an assumed
    /// value is assumed; a step the bound's type cannot follow states none.
    fn part_stood_in(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState) -> Option<InferredType> {
        use crate::model::file_analysis::{PathStep, Place, Slot, Slots};
        let WitnessAttachment::Place(place) = q.attachment else { return None };
        if place.is_variable() {
            return None;
        }
        let root = WitnessAttachment::Place(Box::new(Place::variable(place.root.clone())));
        let root_q = q.derive(&root);
        let (_, ty, evidence, _) = bound_entered(bag, &root_q)?;
        if !evidence.stands_in_only() {
            return None;
        }
        let whole = self.bound_type(bag, &root_q, state, ty)?;
        place.path.iter().try_fold(whole, |t, step| match step {
            PathStep::Array(Slots::One(Slot::Const(i))) => t.element(i32::try_from(*i).ok()?, class_order(q)),
            PathStep::Hash(Slots::One(Slot::Const(k))) => t.key_value(k).flatten(),
            PathStep::Array(_) | PathStep::Hash(_) | PathStep::Deref | PathStep::Member(_) => None,
        })
    }

    /// The type a bound states, its alias edge chased.
    fn bound_type(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, ty: &BoundType) -> Option<InferredType> {
        let stated = match ty {
            BoundType::Refined(both) => {
                let halves = (self.bound_type(bag, q, state, &both.says), self.bound_type(bag, q, state, &both.under));
                Some(match halves {
                    (Some(says), Some(under)) => refined_by_reader(q, says, under),
                    (says, under) => under.or(says)?,
                })
            }
            BoundType::Type(_) | BoundType::Edge(_) => {
                let read = ty.read(class_order(q), &mut |att| self.query_rec(bag, &ReducerQuery::new(att, q.context), state).handed_on().map(BagType::of));
                read.map(|t| t.handed_on().clone())
            }
        };
        match ty {
            BoundType::Edge(_) => stated,
            BoundType::Type(_) | BoundType::Refined(_) => stated.map(|t| bind_invocant(t, q.supplied_receiver(), class_order(q))),
        }
    }

    /// What the file a plugin's code stands in answers, where the code's own
    /// bag states nothing of the class member `q` asks: that file is the next
    /// rung, and it walks the rest of the ladder as its own.
    fn asked_of_the_file(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, home: &WitnessBag, home_ctx: &BagContext) -> Option<ReducedValue> {
        let receiver = q.receiver().clone().map(|t| self.force_crossing(bag, q.context, state, t));
        let args = {
            let mut hand = |t: &_| self.arg_leaving(bag, q.context, state, Clone::clone(t));
            q.args().map_types(&mut hand)
        };
        let home_q = q.derive(q.attachment).with_context(Some(home_ctx)).with_values_handed(receiver, args);
        match (*self.query_rec(home, &home_q, state).filed()).clone() {
            ReducedValue::Type(t) => Some(ReducedValue::Type(self.force_crossing(home, home_q.context, state, t))),
            ReducedValue::None => None,
            v @ ReducedValue::Effects(_) => Some(v),
        }
    }

    /// The ladder for a class-keyed attachment the local bag couldn't
    /// answer, first answer wins:
    ///
    ///   1. the class's candidate files (`class_candidates`) — a reopened
    ///      package's member lives in whichever file defines it. A callable
    ///      another file puts in the class is its own too
    ///      (`CandidateHop::Installers`);
    ///   2. the class's ancestry (`parents_of`: local ∪ cross-file ∪ its
    ///      rails), the same attachment re-keyed per parent in MRO
    ///      order;
    ///   3. for a callable, the files whose plugin namespaces bridge one by
    ///      that name to the class (`$app->helper(x => sub {...})` makes `x`
    ///      a method of the app's rail), asked like a candidate: their bag
    ///      carries `Member{class, name} → Edge(Symbol(entity))`. Last, as
    ///      Perl's dispatch reaches such a helper only after the real MRO
    ///      misses, and listed only when the hops above answered nothing.
    ///
    /// The shared visited set breaks local and cross-file cycles.
    ///
    /// Out of line for the stack: `query_rec_body` is live once per hop.
    #[inline(never)]
    fn class_fallback(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        ladder: &ClassLadder,
        otherwise: Option<InferredType>,
    ) -> Option<ReducedValue> {
        use std::ops::ControlFlow;
        // The class's own answer was cut short: a rung would speak over it.
        if state.open_effect().effect.refused {
            return None;
        }
        let ctx = q.context?;
        if let Some((home, home_ctx)) = ctx.stands_in {
            return self.asked_of_the_file(bag, q, state, home, home_ctx);
        }
        let mut rungs = RungAnswers::new(q);
        match ctx.index.answering() {
            _ if !ladder.cross_file => {}
            Some(idx) => {
                let v = self.class_candidates_node(bag, q, state, idx, ladder);
                if let ControlFlow::Break(v) = rungs.offer(ladder, state, v.unwrap_or(ReducedValue::None)) {
                    return v;
                }
            }
            None => {
                if ctx.index.holds_exits() {
                    // The exit is a question the reader asks its own index,
                    // held as an unknown of the system: a call when the
                    // member is a callable's return, else the read itself.
                    return Some(ReducedValue::Type(hold_asked(question_of(q.attachment, q), q, otherwise)));
                }
            }
        }
        // A callable the class defines hides every parent's, typed or not,
        // and so does one it imported: the call runs that module's sub.
        let defines = class_defines(bag, ctx, q.attachment);
        if let Some(idx) = ctx.index.answering().filter(|_| ladder.cross_file && ladder.callable.is_some()) {
            let v = self.class_candidates(bag, q, state, idx, ladder, CandidateHop::Installers, None);
            if let ControlFlow::Break(v) = rungs.offer(ladder, state, v.unwrap_or(ReducedValue::None)) {
                return v;
            }
        }
        let imported = (!defines).then(|| imported_callable(ctx, q.attachment)).flatten();
        if let Some(att) = &imported {
            // The class has the sub as its module installed it, wrapped.
            let sub = Called::looked_up(bag, q.context, att.clone());
            let v = self.query_rec(bag, &ladder.keep_arity(q.derive(sub.attachment())), state).filed();
            if let ControlFlow::Break(v) = rungs.offer(ladder, state, (*v).clone()) {
                return v;
            }
        }
        if let Some(rekey) = ladder.rekey.filter(|_| !defines && imported.is_none()) {
            let v = self.class_ancestry(bag, q, state, ctx, ladder, rekey);
            if let ControlFlow::Break(v) = rungs.offer(ladder, state, v.unwrap_or(ReducedValue::None)) {
                return v;
            }
        }
        if ladder.callable.is_some() {
            match ctx.index.answering() {
                _ if !ladder.cross_file => {}
                Some(idx) => {
                    let v = self.class_candidates(bag, q, state, idx, ladder, CandidateHop::Bridging, None);
                    if let ControlFlow::Break(v) = rungs.offer(ladder, state, v.unwrap_or(ReducedValue::None)) {
                        return v;
                    }
                }
                // A bridging file is a candidate no index-less chase can
                // enumerate.
                None => {}
            }
        }
        rungs.rest()
    }

    /// Hop (1) of `class_fallback` as a fan-out node (`fan_out_node`). Only
    /// the fan-out is bag-free: the ancestry hop reduces the
    /// re-keyed attachment on the bag that asked, and a candidate's own bag
    /// can know its parent's member (`my $self = Parent->new; $self->{k} =
    /// {}`) where the asker's cannot, so the skipped frame still walks it.
    fn class_candidates_node(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        idx: &dyn crate::model::file_analysis::CrossFileLookup,
        ladder: &ClassLadder,
    ) -> Option<ReducedValue> {
        let key = (
            FanOut::Class { asked: q.attachment.clone(), of: q.context.and_then(|c| c.whose(ladder.owner)).map(|f| f.path.clone()) },
            receiver_key(q.keyed().receiver),
            ladder.callable.map_or(ArgCount::NoCall, |_| q.keyed().arity_hint),
            ladder.callable.and(q.keyed().demand),
        );
        let returns = q.attachment.answers_a_return().then(|| Closing::of(q));
        let asker = q.context.and_then(|c| c.asked_in).filter(|_| super::session::visible_declarers(idx, ladder.owner).turn_on_programs());
        let programs = asker.map(|asker| ladder.heard_by(idx, asker));
        state.fan_out_node(Some(q), key, q.keyed().args_types_key(), programs, returns, Some((self, bag, q)), |state, pos| {
            self.class_candidates(bag, q, state, idx, ladder, CandidateHop::Declarers, Some(pos))
        })
    }

    /// Hop (2) of `class_fallback`: the attachment re-keyed per parent, MRO
    /// order.
    fn class_ancestry(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        ctx: &BagContext,
        ladder: &ClassLadder,
        rekey: fn(&WitnessAttachment, String) -> WitnessAttachment,
    ) -> Option<ReducedValue> {
        let parents = looked_in_past(bag, ctx, rekey, ladder.owner, q.attachment);
        let mut rungs = RungAnswers::new(q);
        for p in parents {
            let parent_att = rekey(q.attachment, p);
            let sub_q = ladder.keep_arity(q.derive(&parent_att));
            let v = self.query_rec(bag, &sub_q, state).filed();
            // Classes that inherit from each other bring the walk back to a
            // class it is already on. Where none of them defines the member
            // that is no answer, not a value waiting on itself: solved as
            // one it would have no value, and its reader never run.
            if matches!(&*v, ReducedValue::Type(t) if t.is_pending()) && undefined_round(bag, ctx, rekey, ladder.owner, &parent_att) {
                continue;
            }
            if let std::ops::ControlFlow::Break(v) = rungs.offer(ladder, state, (*v).clone()) {
                return v;
            }
            // The first class that defines the callable is the one the call
            // runs: one that types nothing still ends the walk, and the
            // parents after it say nothing of the call.
            if matches!(*v, ReducedValue::None) && defined_up_from(bag, ctx, rekey, &parent_att) {
                break;
            }
        }
        rungs.rest()
    }

    /// Hops (1) and (3) of `class_fallback`: every file declaring the class,
    /// or bridging the callable to it, asked in ladder order
    /// (`CandidateAnswers`), with the consult pre-filter (`sweep_candidate_may_answer`)
    /// skipping declarers the rows prove silent.
    ///
    /// Out of line, and `#[inline(never)]`, because of the STACK. This block's
    /// locals — two capture-heavy `attempt` closures, the conclusion-outcome
    /// bookkeeping, the equivalence probes — otherwise live in the caller's
    /// frame, and the caller is `query_rec_body`, which is live once per MRO
    /// hop. An index-less chase
    /// (a hand-built FA) never enters here at all, so keeping it inline
    /// charged every one of those hops for a block it does not run.
    #[inline(never)]
    fn class_candidates(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        idx: &dyn crate::model::file_analysis::CrossFileLookup,
        ladder: &ClassLadder,
        hop: CandidateHop,
        fan_out: Option<u32>,
    ) -> Option<ReducedValue> {
        if let Some(out) = q.leaving_call(None) {
            state.push_effect(Some(q));
            let v = self.class_candidates(bag, &out, state, idx, ladder, hop, fan_out);
            state.pop_effect(Some(q));
            return v;
        }
        let mut held = OpenReads::default();
        let out = self.class_candidates_each(bag, q, state, idx, ladder, hop, fan_out, &mut held);
        state.restore_open_reads(q, held);
        out
    }

    /// `class_candidates`' walk. `held`: the reads `q` had made before the
    /// candidate in hand, set aside so that what each candidate reads is
    /// told apart and remembered with its answer.
    #[allow(clippy::too_many_arguments)]
    fn class_candidates_each(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        idx: &dyn crate::model::file_analysis::CrossFileLookup,
        ladder: &ClassLadder,
        hop: CandidateHop,
        fan_out: Option<u32>,
        held: &mut OpenReads,
    ) -> Option<ReducedValue> {
        use std::ops::ControlFlow;
        let package = ladder.owner;
        let mut answers = CandidateAnswers::new(q);
        // A bridged entity lives under the plugin's home package, so a
        // bridging file is found by the callable's name, and a file that both
        // declares the class and bridges to it may answer for a member its
        // rows file under another container.
        let candidates = match hop {
            CandidateHop::Declarers => match q.context.and_then(|c| c.whose(package)) {
                Some(file) => std::sync::Arc::new(crate::model::file_analysis::Declarers::in_program_of(idx, file, package, ladder.callable)),
                None => super::session::visible_declarers(idx, package),
            },
            CandidateHop::Installers => {
                let mut installing = idx.declaring_files(package, ladder.callable?);
                if installing.is_empty() {
                    return None;
                }
                let declaring = super::session::visible_declarers(idx, package);
                installing.retain(|f| !declaring.each().any(|(_, d)| d.path == f.path));
                std::sync::Arc::new(crate::model::file_analysis::Declarers { copies: Vec::new(), openers: idx.by_program(installing) })
            }
            CandidateHop::Bridging => {
                let callable = ladder.callable?;
                let mut bridging: Vec<std::sync::Arc<crate::model::file_analysis::CachedModule>> = Vec::new();
                idx.for_each_entity_bridged_to_named(package, callable, &mut |_m, cached, sym| {
                    if sym.name == callable
                        && matches!(sym.kind, crate::model::file_analysis::SymKind::Sub | crate::model::file_analysis::SymKind::Method)
                        && !bridging.iter().any(|c| c.path == cached.path)
                    {
                        bridging.push(std::sync::Arc::clone(cached));
                    }
                    std::ops::ControlFlow::Continue(())
                });
                std::sync::Arc::new(crate::model::file_analysis::Declarers { copies: Vec::new(), openers: idx.by_program(bridging) })
            }
        };
        // What the asker hands another file (its receiver, its arguments)
        // leaves no term behind, as an answer leaving a bag leaves none:
        // the memo, the stored row and the chase all take the handed values.
        let handed_receiver = q.keyed().receiver.clone().map(|t| self.force_crossing(bag, q.context, state, t));
        // The unknowns of a round call go as they are: they are of no file,
        // and the calls that solve them are in the body this asks for.
        let round = q.keyed().args.round();
        let handed_args = {
            let mut hand = |t: &InferredType| match round {
                Some(_) => self.force_crossing(bag, q.context, state, t.clone()),
                None => self.arg_leaving(bag, q.context, state, t.clone()),
            };
            q.keyed().args.map_types(&mut hand)
        };
        // The memo spelling of this query: point-free, because the answers
        // below are computed point-free (cross-file sub-queries normalize the
        // consumer's point out) and a point-carrying key made every call site
        // a fresh memo miss.
        let memo_q = ladder.keep_arity(q.derive(q.attachment))
            .at(None)
            .with_context(None)
            .with_values_handed(q.keyed().receiver.clone(), handed_args.clone());
        // The sweep-tier spelling of the same key — shared across files and
        // workers where a batch sweep opened the store (SweepAnswerGuard).
        let verdict_key = super::ConsultVerdictKey::of(&memo_q);
        let keyed = memo_q.passed().intersect(KEYED_BINDERS);
        let defines = |cached: &crate::model::file_analysis::CachedModule| {
            hop != CandidateHop::Declarers
                || ladder.callable.is_some_and(|name| idx.declaring_files(package, name).iter().any(|f| f.path == cached.path))
        };
        for (group, cached) in candidates.each() {
            if let ControlFlow::Break(v) = answers.enter(ladder, q, state, group) {
                return v;
            }
            // The reducers above have asked this file already.
            if cached.is_file_of(q.context.and_then(|c| c.file), bag.id()) {
                continue;
            }
            state.set_open_reads_aside(q, held);
            // What this candidate's answer costs, from here to where it is
            // remembered: what a hit on it charges again.
            let mut cand_frame = Some(crate::util::query_budget::open_frame());
            // Rehydrate the target file's bag if its resident copy
            // was Slice-2-evicted; the cross-file chase reads its
            // witnesses (`docs/adr/memory-slice-2-lru.md`).
            let attempt =
                |full: &std::sync::Arc<crate::model::file_analysis::FileAnalysis>,
                 state: &mut _| {
                    let cached_ctx = full.bag_context_reading(super::IndexReads::new(Some(idx)));
                    let sub_q = {
                        // Cross-file: the point is CONSUMER-file coordinates,
                        // meaningless against the provider's spans (the
                        // imported-sub recursion in query.rs already passes
                        // None). Point-free is also what lets the memo key
                        // below collapse across call sites — keyed WITH the
                        // point, a hash key read at 500 sites was 500 memo
                        // misses per candidate.
                        ladder.keep_arity(q.derive(q.attachment))
                            .at(None)
                            .with_context(Some(&cached_ctx))
                            .with_values_handed(handed_receiver.clone(), handed_args.clone())
                    };
                    // A value leaving its bag leaves no term behind.
                    match (*self.query_rec(&full.witnesses, &sub_q, state).filed()).clone() {
                        ReducedValue::Type(t) => ReducedValue::Type(self.force_all(&full.witnesses, sub_q.context, state, t)),
                        v => v,
                    }
                };
            // This candidate's contribution, remembered ACROSS
            // top-level queries. `attempt` is a pure function of
            // (candidate file, attachment, receiver, arity, arguments) —
            // the whole key now that the point is normalized out — so one
            // walk derives it once instead of once per call site.
            // A hit in either memo tier reads what the answer read when it
            // was made, and the session's records what its walk did.
            if let Some(hit) =
                super::session::candidate_answer(idx, &cached.path, &memo_q).filter(|hit| round.is_none() && hit.paid.serve())
            {
                q.read(hit.read);
                if let Some(effect) = &hit.effect {
                    state.replay(Some(q), effect);
                }
                if let ControlFlow::Break(v) = answers.offer(ladder, state, (*hit.value).clone(), cached, || defines(cached)) {
                    return v;
                }
                continue;
            }
            // The sweep tier, behind the (cheaper) session memo: a verdict
            // another file's build already derived this sweep.
            if let Some((hit, read, paid)) = idx
                .sweep_consult_answer(&cached.path, &verdict_key)
                .filter(|_| round.is_none())
                .map(|(hit, read, node)| (hit, read, Paid::of(node)))
                .filter(|(_, _, paid)| paid.serve())
            {
                q.read(read);
                if let Some(began) = state.began {
                    super::session::remember_candidate_answer(idx, began, &cached.path, &memo_q, &hit, read, None, paid);
                }
                if let ControlFlow::Break(v) = answers.offer(ladder, state, (*hit).clone(), cached, || defines(cached)) {
                    return v;
                }
                continue;
            }
            // The rows-backed pre-filter, behind both memo tiers (their hit
            // is cheaper) and ahead of the budget spend (a skip is not a
            // consult). A skip is remembered as the `None` verdict it
            // claims, so each (candidate, key) pair is probed once and
            // memo-hits thereafter — the same first-encounter floor as the
            // chase it replaces, at a row probe instead of a decode.
            let prefilter_denied = hop == CandidateHop::Declarers
                && !(ladder.callable.is_some() && cached.analysis.namespaces_bridge_to(package))
                && ladder.rows_member.is_some_and(|(member, attributed)| {
                    !sweep_candidate_may_answer(idx, cached, package, member, attributed)
                });
            if prefilter_denied {
                crate::util::ghost_stats::count("consult.prefilter_skip");
                // Remembered for this session only. Across a sweep the row
                // probe has a memo of its own, by file and member: a verdict
                // per argument list on top of it is one entry for every file
                // of a package hundreds of files fill.
                if let Some(began) = state.began.filter(|_| !state.open_effect().effect.refused) {
                    let paid = Paid::of(cand_frame.take().and_then(|f| f.close(cost_key(&(&*cached.path, &verdict_key)), crate::util::query_budget::Walk::Whole)));
                    super::session::remember_candidate_answer(idx, began, &cached.path, &memo_q, &ReducedValue::None, state.open_reads_since_aside(q, keyed), None, paid);
                }
                continue;
            }
            if !super::session::spend_consult(idx) {
                state.refuse_consult();
                answers.untold = true;
                break;
            }
            crate::util::ghost_stats::count("moc.provider_fetched");
            crate::util::ghost_stats::count(ladder.fetch_tag);
            // Attribution twin of `mocpkg.*`: which class family drives the
            // FETCHES (each one a decode on LRU miss), not just the queries.
            crate::util::ghost_stats::count(if package == "main" {
                "mocfetch.main"
            } else {
                "mocfetch.other"
            });
            // A file slow because of this one says so.
            let _asking = crate::util::slow_files::asking(&cached.path);
            // The three costs of one cross-file consult, split
            // because a conclusion layer would remove the first
            // two and CANNOT remove the third (enrichment is bag
            // surgery). Sizing stage 2 means knowing which is
            // which, not the total.
            //
            // These NEST over the `decode.*` stage split rather
            // than restating it: a miss here descends through
            // `bagcache.decode` into `decode.2_zstd`/`3_bincode`.
            // Summing a `consult.*` against a `decode.*` term
            // double-counts the same microseconds.
            // A stored system for this key answers it with the asker's own
            // receiver, arguments and index: no decode, no chase of the file.
            // A row is stamped with the bag it was solved from, so only a
            // sealed analysis keeps one.
            let stored_key = stored::key_of(q, ladder).zip(cached.analysis.equations_stamp());
            let mut full = None;
            // A key asked for the first time is solved once to the file's
            // edge and kept; this ask and every later one read that row, with
            // no decode of the file.
            let row = match stored_key.as_ref() {
                Some((sk, stamp)) if idx.reserve_stored_row(&cached.path, *stamp, sk) => {
                    let f = crate::util::ghost_stats::timed("consult.bag_present", || idx.bag_present(cached));
                    let row = crate::util::ghost_stats::timed("consult.stored_record", || self.residual_row(&f.witnesses, &f.bag_context(None), q, ladder));
                    idx.record_stored_row(&cached.path, *stamp, sk, row.clone());
                    full = Some(f);
                    Some(std::sync::Arc::new(row))
                }
                Some((sk, stamp)) => idx.stored_row(&cached.path, *stamp, sk),
                None => None,
            };
            let own = |state: &QueryState, v| match fan_out {
                Some(pos) => state.own_answer(pos, v, || defines(cached)),
                None => v,
            };
            if let Some(row) = row {
                let answered = stored_key.as_ref().and_then(|(_, stamp)| {
                    let bag = WitnessBag::of_rows(&cached.path, *stamp);
                    crate::util::ghost_stats::timed("consult.stored", || self.answer_stored(cached, &bag, q, ladder, state, &row, handed_receiver.clone(), handed_args.clone()))
                });
                if let Some(v) = answered {
                    crate::util::ghost_stats::count("consult.stored_answer");
                    let v = own(state, v);
                    let read = state.open_reads_since_aside(q, keyed);
                    state.remember_candidate(idx, &cached.path, &memo_q, &verdict_key, cand_frame.take().and_then(|f| f.close(cost_key(&(&*cached.path, &verdict_key)), crate::util::query_budget::Walk::Whole)), &v, read, None);
                    match answers.offer(ladder, state, v, cached, || defines(cached)) {
                        ControlFlow::Break(v) => return v,
                        ControlFlow::Continue(()) => continue,
                    }
                }
                crate::util::ghost_stats::count("consult.stored_unanswered");
            }
            let full = match full {
                Some(f) => f,
                None => crate::util::ghost_stats::timed("consult.bag_present", || idx.bag_present(cached)),
            };
            // The walk in a frame of its own, so what it records can be
            // remembered with its answer (`session::CandidateAnswer`).
            state.push_effect(Some(q));
            let v = {
                let v = crate::util::ghost_stats::timed(
                    "consult.attempt", || attempt(&full, state));
                crate::util::ghost_stats::count(if v == ReducedValue::None {
                    "moc.provider_no_answer"
                } else {
                    "moc.provider_answered"
                });
                if v != ReducedValue::None {
                    v
                } else {
                // Fallback-on-miss (R4): the package file's method
                // return may chain through ITS OWN imports —
                // invisible to the raw bag, present in the
                // enriched overlay.
                if crate::util::ghost_stats::enabled() {
                    crate::util::ghost_stats::count(&format!("consult.{}", ladder.site));
                }
                // `serves_enriched` first: when the overlay is off (one-shot
                // CLI) the fetch below returns the bag it already has, so the
                // retry is a guaranteed no-op paid per escalation.
                if idx.serves_enriched() {
                    let enriched = crate::util::ghost_stats::timed(
                        "consult.enriched", || idx.enriched_present(cached));
                    if enriched.witnesses.id() != full.witnesses.id() {
                        attempt(&enriched, state)
                    } else {
                        ReducedValue::None
                    }
                } else {
                    ReducedValue::None
                }
                }
            };
            let walk_effect = Some(state.pop_candidate_effect(q));
            let v = own(state, v);
            let read = state.open_reads_since_aside(q, keyed);
            state.remember_candidate(idx, &cached.path, &memo_q, &verdict_key, cand_frame.take().and_then(|f| f.close(cost_key(&(&*cached.path, &verdict_key)), crate::util::query_budget::Walk::Whole)), &v, read, walk_effect);
            if let ControlFlow::Break(v) = answers.offer(ladder, state, v, cached, || defines(cached)) {
                return v;
            }
        }

        answers.rest(ladder, q, state)
    }

    /// Resolve every Edge witness on `q.attachment` to an `InferredType`
    /// witness via recursive query; non-edge witnesses pass through. The
    /// returned list is fresh-owned so reducers can borrow into it.
    ///
    /// `Edge(Variable{...})` targets are special-cased — variable
    /// resolution needs a scope-chain walk. With
    /// a `BagContext`, this delegates to `query_variable_with_visited` so
    /// the recursion shares the caller's cycle guard (calling the public
    /// `query_variable_type` would reset visited and reopen mutual
    /// `Edge(Variable)` loops).
    fn materialize(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
    ) -> Vec<Witness> {
        // A declared contract (a plugin's override) is the answer to every
        // question it speaks to: the callable's body is not read, so it is
        // never solved, even where the contract names nothing without a
        // receiver. A demand the override leaves out is no claim, and there
        // the body answers (`docs/adr/plugin-system.md` §Type overrides).
        if q.attachment.states_a_contract() {
            let declared: Vec<&Witness> = bag.iter_attachment(q.attachment).filter(|w| w.source.is_override()).collect();
            if !declared.is_empty() {
                let sole = declared.len() == 1;
                let answer = self.materialize_raw(bag, q, state, declared, sole);
                if !answer.is_empty() {
                    return answer;
                }
            }
        }
        if let Some(out) = self.materialize_part(bag, q, state) {
            return out;
        }
        // A variable written N times would otherwise cost N on every read of
        // it, and a chain of `$x = $x->m` reads it once per write.
        let point = q.point();
        let plain = self.materialize_plain(bag, q, state, point);
        // A write grows only a shape: a place that can read as nothing else
        // (an object, a scalar, nothing) reads as if its writes were not
        // there, and only a shape pays for laying them over it. A value that
        // may be one (`Maybe<{..}>`) still lays them, since a guard around a
        // write may have narrowed it to the shape there.
        let writes_at = match q.attachment {
            WitnessAttachment::Place(place) => Some(WitnessAttachment::PlaceWrites(place.clone())),
            _ => None,
        };
        let Some(writes_at) = writes_at.filter(|w| bag.witness_count(w) > 0) else { return plain };
        // A pass still being solved (a loop head read from inside the loop)
        // may be one, which its passes say; so may a join holding one (the
        // head joined with a write's aux unknown past a guarded write).
        let adds = || bag.grows(&writes_at);
        let may_grow = match self.reduce_materialized(&plain, q) {
            ReducedValue::Type(t) => super::lays_writes(&t, adds),
            ReducedValue::Effects(_) | ReducedValue::None => false,
        };
        // A write to a part changes neither the classes nor the kind of
        // what holds it.
        if !may_grow || q.identity() {
            return plain;
        }
        let adopted = self.owned_slot_writes(bag, q, state);
        // Inside a loop being solved too: every path to the read, the back
        // edge included, crosses the latest write that holds there after any
        // write it retires, so those lie outside the read's cone (Lean
        // `cone_exact`, formalisms Solver/Residual.lean). A loop head's
        // equation is the program's, not the reads': a retired write that
        // was the only one asking it means the head is built incompletely.
        let floor = point.and_then(|p| bag.live_floor(q.attachment, p));
        if let Some(f) = floor {
            // Both read from the attachments' orders: a scan of every witness
            // on the place per read made a variable read N times past N
            // writes cost N².
            let raw: Vec<&Witness> = bag
                .floor_window(q.attachment, f)
                .into_iter()
                .chain(adopted.iter())
                .chain(bag.part_writes(q.attachment, &writes_at, Some(f.latest), point))
                .collect();
            return self.lower_and_reach(bag, q, state, &raw, &[]);
        }
        let mut raw = bag.for_attachment(q.attachment);
        raw.extend(adopted.iter());
        raw.extend(bag.part_writes(q.attachment, &writes_at, None, point));
        self.lower_and_reach(bag, q, state, &raw, &[])
    }

    /// What a question that asks a place for one part of its value reads:
    /// the writes that touch the part, the joins of constructs that hold
    /// one, and whether the others made the container (`part_window`).
    fn materialize_part(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState) -> Option<Vec<Witness>> {
        if let Some(arms) = bag.part_arms(q.attachment, q.part()) {
            return Some(self.materialize_reaching(bag, q, state, arms));
        }
        let facts = bag.part_window(q.attachment, q.part(), q.attachment.is_temporal().then(|| q.point()).flatten()?)?;
        let mut standing = facts.standing;
        let mut plain = self.materialize_reaching(bag, q, state, standing.clone());
        // A join of paths that state nothing says the place holds a value
        // nothing types, so a read that goes past one still holds that.
        let untold = facts.past.map(|join| Witness { payload: WitnessPayload::InferredType(BagType::of(InferredType::Unknown)), ..join.clone() });
        if let (Some(untold), ReducedValue::None) = (&untold, self.reduce_materialized(&plain, q)) {
            standing.push(untold);
            plain.push(untold.clone());
        }
        let adds = || !facts.makes.is_empty() || facts.writes.iter().any(|w| !is_escape(w));
        let lays = matches!(self.reduce_materialized(&plain, q), ReducedValue::Type(t) if super::lays_writes(&t, adds));
        if !lays || facts.makes.is_empty() && facts.writes.is_empty() {
            return Some(plain);
        }
        let raw: Vec<&Witness> = standing.into_iter().chain(facts.makes.iter().map(|m| &m.witness)).chain(facts.writes).collect();
        Some(self.lower_and_reach(bag, q, state, &raw, &facts.makes))
    }

    /// A place's value read at a point, opened by every escape that may
    /// reach the read: whoever holds the reference may have written it
    /// since. The escape grows no segment (`lower_extensions_on_stack`), so
    /// a shape standing at its site never stands past it as the read's base;
    /// the read opens what it finds (Lean, 2026-12-17: sound and order-free
    /// when every escape on a path to the read opens it).
    ///
    /// The read stands on the latest whole value it reaches: a write (a
    /// reset names a container no earlier escape held; one written in place
    /// while it is held states that escape again at the reset,
    /// `Builder::place_rewritten`) or a flow join, which
    /// read its arms at their ends and so holds the escapes on them. Only
    /// the escapes past it are this read's: one in an arm that always leaves
    /// reaches no join past the arm, and one later in a loop reaches the
    /// head's read of the back edge. A read at no point reads the place
    /// whole, and every escape stands.
    fn opened_by_escapes(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, materialized: &[Witness], v: ReducedValue) -> ReducedValue {
        let ReducedValue::Type(t) = v else { return v };
        let WitnessAttachment::Place(place) = q.attachment else { return ReducedValue::Type(t) };
        let unblessed = *q.part() == Part::Unblessed;
        // An array or hash is what the code made it, whatever it holds.
        let t = match t.emptied_list().filter(|_| unblessed) {
            Some(empty) => empty,
            None if q.identity() && !unblessed => return ReducedValue::Type(t),
            None => t,
        };
        let writes_at = WitnessAttachment::PlaceWrites(place.clone());
        if bag.witness_count(&writes_at) == 0 {
            return ReducedValue::Type(t);
        }
        let from = q.point().and_then(|p| {
            materialized
                .iter()
                .filter(|w| matches!(&w.payload, WitnessPayload::Reset | WitnessPayload::Unbind | WitnessPayload::Edge(WitnessAttachment::Join { .. })))
                // A join comes before the writes at its own site: a store
                // landing with it stores what the construct gives. So
                // does a reset: a container written in place states the
                // escape it is still under there.
                .map(|w| (w.span.start, matches!(w.payload, WitnessPayload::Unbind)))
                .filter(|(at, _)| p.reaches(*at))
                .max()
        });
        let by: super::solver::engine::Escapes = bag
            .escapes_of(q.attachment, &writes_at, q.part(), from.map(|(at, _)| at), q.point())
            .into_iter()
            .filter(|w| from.is_none_or(|(at, past)| w.span.start > at || !past))
            // Handed on by the very use that asks, nobody had it before.
            .filter(|w| !unblessed || q.point().is_none_or(|p| p.at != w.span.start))
            .filter_map(|w| match &w.payload {
                // Whoever holds the container itself may bless it; whoever
                // holds a part of it can't.
                WitnessPayload::Extend(x) if unblessed && !matches!(x.hops[..], [crate::model::file_analysis::WriteKey::Unknown]) => None,
                WitnessPayload::Extend(x) => Some((x.hops.clone(), x.how.replaces)),
                _ => None,
            })
            .collect();
        ReducedValue::Type(self.opened_by(bag, q, state, t, by))
    }

    /// `t` past the escapes `by`, each of which may have run, any number of
    /// times and in any order: what the place held, or anything the holder
    /// wrote there. The run is one question to the solver, so a read past N
    /// of them builds the value once and not N times.
    fn opened_by(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, t: InferredType, by: super::solver::engine::Escapes) -> InferredType {
        use super::solver::engine as eng;
        if by.is_empty() {
            return t;
        }
        let order = class_order(q);
        let mut t = t;
        loop {
            // As one write on such a value is (`extend_in_place`): laid one by
            // one below, each round would hold the last under new unknowns, and
            // none would be the one before. A right side typed below may be the
            // first to name one, so each round asks.
            if t.names_a_pass() {
                return eng::mint_aux(t, eng::AuxOp::Opened { by });
            }
            if let Some(opened) = eng::opened_closed(&t, &by, order) {
                return opened;
            }
            crate::util::ghost_stats::count("opened.one_by_one");
            let before = t.clone();
            for (hops, replaces) in by.ways() {
                // A right side put off is typed where the escape goes through
                // it, or it would stay closed.
                let mut open = t.clone();
                if super::mutation_extension::extend_in_place_typing(&mut open, hops, None, Lands::by_reference(*replaces), order, Some(&mut |l| self.force_lazy(bag, q.context, state, l))) {
                    t = crate::model::file_analysis::join(&t, &open, order);
                }
            }
            // One way opens nothing more the second time.
            if by.ways().len() == 1 || t == before || crate::util::query_budget::spent().is_some() {
                return t;
            }
        }
    }

    /// The place's part writes in `raw` laid over its value, read at the
    /// query point.
    fn lower_and_reach(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, raw: &[&Witness], made: &[super::part_window::Made]) -> Vec<Witness> {
        let grown = self.lower_extensions(bag, q, state, raw, made);
        let grown = Self::grown_witnesses(q.attachment, raw, &grown);
        self.materialize_reaching(bag, q, state, Self::splice_grown(raw, &grown))
    }

    /// `materialize` without the place's own writes.
    fn materialize_plain(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        point: Option<ReadPoint>,
    ) -> Vec<Witness> {
        if let Some(live) = point.and_then(|p| bag.live_at(q.attachment, p)) {
            return self.materialize_raw(bag, q, state, live, false);
        }
        let adopted = self.owned_slot_writes(bag, q, state);
        let mut raw = bag.for_attachment(q.attachment);
        raw.extend(adopted.iter());
        if raw.iter().any(|w| matches!(w.payload, WitnessPayload::Extend(_))) {
            let grown = self.lower_extensions(bag, q, state, &raw, &[]);
            let grown = Self::grown_witnesses(q.attachment, &raw, &grown);
            return self.materialize_reaching(bag, q, state, Self::splice_grown(&raw, &grown));
        }
        self.materialize_reaching(bag, q, state, raw)
    }

    /// The writes of a stored member's `SlotWrites` bucket whose object is
    /// an instance of the member's owner, as the slot's value edges. The
    /// build filed them by key because it could not type the object; the
    /// object is asked here, at the write, where the index can answer.
    ///
    /// A write whose object is a value still being solved is the slot's on
    /// the condition that the object is one of the owner's (`written_when`):
    /// it is neither dropped nor taken, so what the slot holds does not
    /// depend on which question entered the cycle.
    fn owned_slot_writes(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState) -> Vec<Witness> {
        let Some((owner, index)) = self.slot_owners(bag, q, state) else { return Vec::new() };
        let writes = index.by_class.get(owner).map_or(&[][..], |ws| ws);
        let sole = writes.len() == 1 && index.unsettled.is_empty() && bag.for_attachment(q.attachment).is_empty();
        let mut out: Vec<Witness> = Vec::with_capacity(writes.len());
        for SortedWrite { write, on_own } in writes {
            let mut w = Witness { attachment: q.attachment.clone(), ..write.clone() };
            let Some(writers) = writers_question(q, *on_own) else {
                out.push(w);
                continue;
            };
            match &mut w.payload {
                WitnessPayload::Extend(x) => {
                    x.value = x.value.take().map(|v| super::WrittenValue::ByAnother(Box::new(v)));
                    out.push(w);
                }
                _ => out.extend(self.materialize_raw(bag, &writers, state, vec![&w], sole)),
            }
        }
        for (object, w) in index.unsettled.iter().filter(|(object, _)| !may_be(object, owner)) {
            if let Some(t) = self.written_when(bag, q, state, object, owner, w) {
                out.push(Witness { attachment: q.attachment.clone(), source: w.source.clone(), payload: WitnessPayload::InferredType(BagType::of(t)), span: w.span });
            }
        }
        out
    }

    /// What the callable a stored row is made of writes to `slot` itself, out
    /// of what its caller passes. The slot is another question of the file
    /// (`another_key`), asked in no call, where such a write says nothing;
    /// so a read of the slot in the same body holds these beside it.
    fn written_as_called(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, slot: &WitnessAttachment) -> Option<InferredType> {
        let ctx = q.context?;
        ctx.index.row_of()?;
        let callable = q.keyed().args.bound_in(bag)?;
        let att = WitnessAttachment::WrittenAsCalled { slot: Box::new(slot.clone()), callable, every: false };
        let asked = q.derive(&att).at(None).uncounted();
        self.query_rec(bag, &asked, state).handed_on()
    }

    /// What the body of `callable` writes to `slot` under the call `q`, each
    /// write read once: `every` one, or those that turn on the call.
    fn writes_as_called(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, slot: &WitnessAttachment, callable: SymbolId, every: bool) -> Option<InferredType> {
        let ctx = q.context?;
        let WitnessAttachment::Member { owner, space, name, aspect: MemberAspect::Holds } = slot else { return None };
        let by_key = WitnessAttachment::SlotWrites { space: *space, name: name.clone() };
        let own = |at: Point| {
            let site = ctx.scopes.at(at).map(|s| s.id);
            crate::model::file_analysis::owning_callable_where(ctx.scopes, site, |s| s == callable).is_some()
        };
        let slot_q = q.derive(slot).at(None).uncounted();
        // What is written to is asked its class alone, as the slot's own
        // answer asks it (`sort_slot_writes`).
        let object_q = slot_q.derive(slot).for_identity();
        let read_as = |state: &mut QueryState, q: &ReducerQuery, w: &Witness, of: &WitnessAttachment| {
            let edge = Witness { attachment: slot.clone(), source: w.source.clone(), payload: WitnessPayload::Edge(of.clone()), span: w.span };
            self.materialize_raw(bag, q, state, vec![&edge], true).into_iter().find_map(|h| match h.payload {
                WitnessPayload::InferredType(t) => Some(t.into_handed_on()),
                _ => None,
            })
        };
        let read = |state: &mut QueryState, w: &Witness, of: &WitnessAttachment| read_as(state, &slot_q, w, of);
        // One that reads nothing of the call is in the slot's own answer: so
        // is one still being solved, where that turns on nothing passed.
        let mut turns = super::solver::engine::TurnsOnAnother::default();
        let mut of_the_call = |t: &InferredType| every || turns.any_in(t);
        let mut out: Vec<InferredType> = Vec::new();
        // Filed on the member where the build knew the object's class.
        for w in bag.iter_attachment(slot) {
            let WitnessPayload::Edge(value @ WitnessAttachment::Expr(at)) = &w.payload else { continue };
            if own(at.start) {
                out.extend(read(state, w, value).filter(&mut of_the_call));
            }
        }
        for w in bag.iter_attachment(&by_key).filter(|w| own(w.span.start)) {
            let WitnessPayload::SlotWrite { receiver, value } = &w.payload else { continue };
            let written = match value {
                super::SlotValue::Holds(v) => read(state, w, v),
                super::SlotValue::Extends(x) => {
                    let v = x.value.as_ref().and_then(|v| self.laid_value(bag, &slot_q, state, &x.hops, None, v));
                    super::vivify(&x.hops, v.as_ref(), true)
                }
            };
            let Some(written) = written.filter(&mut of_the_call) else { continue };
            // Of a slot nothing replaces later, what is written to is made here.
            if every {
                out.push(written);
                continue;
            }
            let Some(object) = read_as(state, &object_q, w, receiver) else { continue };
            match super::solver::engine::may_be_unsolved(&object) {
                true => out.push(written_on(object, owner, written)),
                false if may_be(&object, owner) => out.push(written),
                false => {}
            }
        }
        crate::model::file_analysis::join_all(&out, class_order(q))
    }

    /// Whether some write lands on `q`'s slot whatever is still being solved.
    fn slot_is_written(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState) -> bool {
        self.slot_owners(bag, q, state).is_some_and(|(owner, index)| index.by_class.contains_key(owner))
    }

    /// What the slot write `w` on `object`, a value the solver holds by
    /// name, leaves in the slot of an `owner`: the value written, or the
    /// slot's own value with the write laid over it, where the object is an
    /// `owner` and nothing where it is not.
    #[allow(clippy::too_many_arguments)]
    fn written_when(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, object: &InferredType, owner: &str, w: &Witness) -> Option<InferredType> {
        use super::solver::engine::{mint_aux, AuxOp};
        // The object may turn out to be the writer's own, where its method can
        // be called on an `owner`: only where it cannot is `$self` another's.
        let writers = writers_question(q, may_run_on(q, w.span.start, owner));
        let writers = writers.as_ref().unwrap_or(q);
        let written = match &w.payload {
            WitnessPayload::Extend(x) => {
                let mut waits = Calls::default();
                if let Some(call) = &x.written_by {
                    let ends = self.expr_ends(bag, writers, state, call, EndsAsk::ArgWrites);
                    waits = waits_of(bag, writers, std::slice::from_ref(call), EndsAsk::ArgWrites);
                    if ends.is_some_and(|e| !e.contains(super::types::Ends::WRITES_ARGS)) {
                        return None;
                    }
                }
                // The write lands on what the slot holds, which is this
                // frame's own answer.
                let pos = state.frame_of(&visited_key(bag, q), q)?;
                let slot = InferredType::pending(state.frame_name(pos));
                let value = x.value.as_ref().and_then(|v| self.laid_value(bag, writers, state, &x.hops, Some(&slot), v));
                let value = held_if(waits, Default::default(), value);
                let laid = mint_aux(slot, AuxOp::Extend { hops: x.hops.clone(), value: value.clone(), how: x.how });
                match super::vivify(&x.hops, value.as_ref(), true) {
                    Some(made) => crate::model::file_analysis::join(&made, &laid, class_order(q)),
                    None => laid,
                }
            }
            _ => {
                let held = self.materialize_raw(bag, writers, state, vec![w], false);
                held.into_iter().find_map(|h| match h.payload {
                    WitnessPayload::InferredType(t) => Some(t.into_handed_on()),
                    _ => None,
                })?
            }
        };
        // Chasing another write, or what this one writes, may have solved
        // the system the object's name was of.
        let ReducedValue::Type(object) = state.read_settled(ReducedValue::Type(object.clone()), q) else { return None };
        match super::solver::engine::may_be_unsolved(&object) {
            true => Some(written_on(object, owner, written)),
            false => may_be(&object, owner).then_some(written),
        }
    }

    /// `q`'s owner, and the writes to its key by the class each write's
    /// object is, where some write is filed under the key.
    ///
    /// Every owner's read of the key needs the same objects, so the index is
    /// built once and kept (`MemoAnswer::SlotOwners`): asked per read, N
    /// classes writing one key in one file cost N reads of N chases. It is
    /// built on the reader's own path, so an object that reads this slot, or
    /// another slot of a cycle this one is on, meets the frames already open
    /// for them; an index that met one is this read's alone.
    fn slot_owners<'q>(&self, bag: &WitnessBag, q: &'q ReducerQuery, state: &mut QueryState) -> Option<(&'q str, std::sync::Arc<SlotOwnerIndex>)> {
        let WitnessAttachment::Member { owner, space, name, aspect: crate::model::witnesses::MemberAspect::Holds } =
            q.attachment
        else {
            return None;
        };
        let bucket_att = WitnessAttachment::SlotWrites { space: *space, name: name.clone() };
        if bag.for_attachment(&bucket_att).is_empty() {
            return None;
        }
        let key = slot_owners_key(bag, q, &bucket_att);
        let kept = key.as_ref().and_then(|(stamp, fk)| {
            with_current_memo(stamp, |memo| match memo.get(&MemoKey::Fold(fk.clone())) {
                Some((MemoAnswer::SlotOwners(index), effect, paid)) if paid.serve() => Some((std::sync::Arc::clone(index), std::sync::Arc::clone(effect))),
                _ => None,
            })
            .flatten()
        });
        if let Some((index, effect)) = kept {
            crate::util::ghost_stats::count("slot_owners.hit");
            // What the objects' chase recorded was reached through a combining
            // frame, as it was when the read that built it chased them.
            state.replay(None, &effect);
            return Some((owner, index));
        }
        let path_key = (bag.id(), bucket_att.clone());
        if let Some(kept) = state.slot_indices.get(&path_key).cloned() {
            crate::util::ghost_stats::count("slot_owners.path_hit");
            crate::util::query_budget::reuse(kept.node.as_ref());
            state.replay_hit(None, &kept.effect, kept.low);
            return Some((owner, kept.index));
        }
        crate::util::ghost_stats::count("slot_owners.build");
        // A write's object is asked for its classes alone.
        let bucket_q = ReducerQuery::new(&bucket_att, q.context).for_identity();
        let cost_frame = crate::util::query_budget::open_frame();
        let truncations_before = query_rec_truncations();
        let (pos, outer_low) = state.enter_frame();
        // The bucket's question is no binding of the reader's: what the
        // chase reads of it is not the reader's read. Opaque, since which
        // writes land here depends on each object's value, not on the key.
        state.push_effect(Some(&bucket_q));
        let index = self.sort_slot_writes(bag, &bucket_q, state);
        let effect = state.pop_effect(Some(&bucket_q));
        let (taint, low) = state.leave_frame(pos, outer_low, truncations_before);
        let index = std::sync::Arc::new(index);
        match key {
            Some((stamp, fk)) if taint == Taint::CLEAN && index.unsettled.is_empty() => {
                let key = MemoKey::Fold(fk);
                let node = cost_frame.close(cost_key(&key), crate::util::query_budget::Walk::Whole);
                fold_memo_insert(&stamp, key, MemoAnswer::SlotOwners(std::sync::Arc::clone(&index)), &effect, Paid::of(node));
            }
            _ if taint != Taint::TRUNCATED && !state.short => {
                // An object names a frame no deeper than the reader's.
                let at = low.min(pos - 1);
                let node = cost_frame.close(cost_key(&path_key), crate::util::query_budget::Walk::Whole);
                let entry = CutEntry::SlotOwners(path_key.clone());
                state.assumed.extend(effect.ends_with().map(|(of, how)| AssumedBy { until: of, of, how, entry: entry.clone() }));
                state.cut_at.entry(at).or_default().push(entry);
                state.slot_indices.insert(path_key, PathSlotOwners { index: std::sync::Arc::clone(&index), effect, low, node });
            }
            _ => {}
        }
        Some((owner, index))
    }

    /// Each write of `bucket_q`'s bucket under every class its object may be.
    fn sort_slot_writes(&self, bag: &WitnessBag, bucket_q: &ReducerQuery, state: &mut QueryState) -> SlotOwnerIndex {
        let mut index = SlotOwnerIndex { by_class: Default::default(), unsettled: Vec::new() };
        for w in bag.for_attachment(bucket_q.attachment) {
            let WitnessPayload::SlotWrite { receiver, value } = &w.payload else { continue };
            let write = Witness { attachment: bucket_q.attachment.clone(), source: w.source.clone(), payload: value.member_payload(), span: w.span };
            // The object is an edge from the write, chased as every edge is.
            let probe = Witness { payload: WitnessPayload::Edge(receiver.clone()), ..write.clone() };
            let object = self.materialize_raw(bag, bucket_q, state, vec![&probe], true);
            let types: Vec<&InferredType> = object
                .iter()
                .filter_map(|o| match &o.payload {
                    WitnessPayload::InferredType(t) => Some(t.handed_on()),
                    _ => None,
                })
                .collect();
            // Which of the objects it may be is the method's own: `$c ? $self :
            // $other` writes the other's slot too, where `$self` is not the
            // object read on.
            let classes = types.iter().flat_map(|t| t.each_object()).filter_map(|o| Some((o.class_name()?, o.is_invocant()))).collect();
            for (class, on_own) in one_entry_a_class(classes) {
                index.by_class.entry(class.to_string()).or_default().push(SortedWrite { write: write.clone(), on_own });
            }
            let held = types.into_iter().filter(|t| super::solver::engine::may_be_unsolved(t));
            index.unsettled.extend(held.map(|t| (t.clone(), write.clone())));
        }
        index
    }

    /// `materialize_raw` over the witnesses of `raw` that reach the query
    /// point.
    fn materialize_reaching(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        mut raw: Vec<&Witness>,
    ) -> Vec<Witness> {
        // `join_may_be` reads those that count at the point.
        raw.retain(|w| !matches!(w.payload, WitnessPayload::MayBe(_)));
        // A variable's fact made in a nested block is a region that ends
        // with the block: past it, the fact is not there at all.
        if let Some(p) = q.point() {
            // A write past the point is not the value there: a payload the
            // window decides by position (`is_windowed`) is never read past it.
            raw.retain(|w| {
                super::reaches(w, p.at)
                    && !p.skips_site(w.span.start)
                    && !(w.span.start == w.span.end && w.payload.is_windowed() && !p.reaches(w.span.start))
            });
        }
        let sole = raw.len() == 1;
        self.materialize_raw(bag, q, state, raw, sole)
    }

    /// Replace a place's `Extend` deltas with the shapes they grow: each
    /// delta lays its key over the value standing at its site, as a read
    /// there would see it. Consecutive deltas with nothing else of the place
    /// between them (`SpanIndex::boundary`) form one segment, read once at its
    /// first write and grown in place through the rest, and the segment's
    /// grown shape stands at its last effective write — the point fact that
    /// later reads take. Every other witness keeps its bag order, and the
    /// grown shapes follow them (`splice_grown`).
    ///
    /// A `Holds` member is not temporal: its writes are arms of one value, so each
    /// grown shape JOINS the value it grew from, as the slot's other arms do.
    fn lower_extensions(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        raw: &[&Witness],
        made: &[super::part_window::Made],
    ) -> Vec<(usize, InferredType)> {
        // The fold and the writes it lays (`extend_in_place`, a frame per
        // hop of a nested write) are the deepest leaf of a chase's hop.
        crate::util::stack::with_stack_headroom(|| self.lower_extensions_on_stack(bag, q, state, raw, made))
    }

    #[inline(never)]
    fn lower_extensions_on_stack(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        raw: &[&Witness],
        made: &[super::part_window::Made],
    ) -> Vec<(usize, InferredType)> {
        let temporal = q.attachment.is_temporal();
        let point = q.point();
        let others = super::SpanIndex::of(
            raw.iter().copied().filter(|w| !matches!(w.payload, WitnessPayload::Extend(_))),
        );
        let mut deltas: Vec<(usize, &Witness)> = raw
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, w)| matches!(w.payload, WitnessPayload::Extend(_)))
            // An escape grows no segment of a place: what stands at its site
            // is no base the read past it holds (`opened_by_escapes` opens the
            // value the read finds instead).
            .filter(|(_, w)| !temporal || !is_escape(w))
            // A write in a nested scope holds only inside it.
            .filter(|(_, w)| point.is_none_or(|p| p.reaches(w.span.start) && (w.span.start == w.span.end || p.at <= w.span.end)))
            .collect();
        deltas.sort_by_key(|(_, w)| w.span.start);
        let delta_sites: Vec<Point> = deltas.iter().map(|(_, w)| w.span.start).collect();
        // Grown shapes, keyed by the raw index of the delta they stand at.
        let mut grown: Vec<(usize, InferredType)> = Vec::new();
        let mut current: Option<InferredType> = None;
        // The passes the value under the segment may be, which the shape
        // grown from it still may be (`InferredType::passes_standing`).
        let mut passes: Option<InferredType> = None;
        let order = class_order(q);
        let beside = |t: InferredType, passes: &Option<InferredType>| match passes {
            Some(p) => crate::model::file_analysis::join(&t, p, order),
            None => t,
        };
        let mut last_effective: Option<usize> = None;
        let mut prev: Option<Point> = None;
        let mut slot_writes = super::SlotWrites::default();
        // A use that holds at the read holds of the container each write lays
        // on too, when no write of the whole place stands between: part
        // writes leave the same container. Met after the write alone, "used
        // as a hash" would stand beside the written hash as one the write
        // never reached.
        let uses = point.filter(|_| bag.has_uses()).map_or_else(Vec::new, |p| bag.uses_holding(&WitnessAttachment::Uses(Box::new(q.attachment.clone())), p.at));
        // The last this read stands on: one of a part goes past the joins that
        // touch none of it.
        let marks = raw.iter().filter(|w| matches!(w.payload, WitnessPayload::Reset)).map(|w| w.span.start);
        let reset = marks.filter(|&s| point.is_none_or(|p| p.reaches(s))).max();
        // The uses hold under the writes from `bare` on: a write before the
        // last reset lays over what stood there, which they say nothing of.
        let bare = reset.map_or(0, |r| delta_sites.partition_point(|&at| at < r));
        let uses = if bare < delta_sites.len() { uses } else { Vec::new() };
        let bare = if uses.is_empty() { 0 } else { bare };
        // A read of the place after an earlier one lays only the writes that
        // one did not (`WriteFold`). Only a top-level read keeps its fold:
        // laying a write under an open loop head reads the head's passes. A
        // read made before the statement it is written in (`ReadPoint::skips`)
        // sees none of that statement's writes, so what it lays before them
        // is what any other read does.
        let shared = (temporal && point.is_some() && state.open_heads == 0)
            .then(|| write_fold_key(bag, q, &uses, raw))
            .flatten();
        // The writes a later read lays too, in the same order: up to the
        // first that stands where this one reads (`Made::stands_for`), an
        // escape no write lands after among them (`skip`, below).
        let places = shared.as_ref().map_or_else(Vec::new, |_| bag.places_of(raw, made));
        let moves = |d: &Witness| d.span.start != d.span.end && matches!(&d.payload, WitnessPayload::Extend(x) if super::escapes(&x.hops, x.value.as_ref()));
        let stand = |d: &Witness| !moves(d) || delta_sites.last().is_some_and(|&last| d.span.start < last);
        let laid: Vec<usize> = deltas.iter().map_while(|(j, d)| places.get(*j).copied().flatten().filter(|_| stand(d))).collect();
        let mut shared = shared.filter(|_| !laid.is_empty() && raw.iter().zip(&places).all(|(w, at)| at.is_some() || matches!(w.payload, WitnessPayload::Extend(_))));
        let (low_before, truncations_before) = (state.low_cut, query_rec_truncations());
        let mut cost_frame = shared.as_ref().map(|_| crate::util::query_budget::open_frame());
        if shared.is_some() {
            state.push_effect(Some(q));
        }
        // Something laid here reads where this read stands: a fold that
        // holds it is this read's alone.
        let mut own_read = false;
        let mut run: Option<HeldRun> = None;
        let mut start = 0;
        if let Some((home, fk)) = &shared {
            if let Some(prior) = state.write_folds_of(home, fk, &laid).into_iter().find_map(|kept| self.resume_write_fold(raw, &places, &delta_sites, bare, kept)) {
                crate::util::ghost_stats::count("write_fold.resumed");
                state.replay_hit(Some(q), &prior.effect, Taint::CLEAN);
                start = prior.fold.laid.len;
                grown = prior.grown;
                current = prior.fold.current.clone();
                last_effective = prior.last_effective;
                prev = prior.fold.prev;
                run = prior.fold.run.clone();
            }
        }
        let mut marks = write_fold_marks(start, laid.len());
        // Files the fold of the first `n` writes, and says what it was filed
        // with.
        macro_rules! keep {
            ($n:expr) => {
                shared.take().and_then(|(home, fk)| {
                    let effect = state.pop_effect(Some(q));
                    // Once the query is spent a walk beneath leaves no new
                    // mark: the one that ran out left it.
                    let settled = !own_read
                        && crate::util::query_budget::spent().is_none()
                        && passes.is_none()
                        && state.low_cut == low_before
                        && query_rec_truncations() == truncations_before
                        && effect.cuts.is_empty()
                        && $n > start;
                    let walk = if settled { crate::util::query_budget::Walk::Whole } else { crate::util::query_budget::Walk::Assumed };
                    let node = cost_frame.take().and_then(|f| f.close(cost_key(&MemoKey::WriteFold(fk.clone(), 0)), walk));
                    if settled {
                        let place = |j: usize| places[j].expect("a write laid for later reads has a place");
                        let fold = WriteFold {
                            seen: write_fold_seen(raw, &places, delta_sites[$n - 1]),
                            grown: grown.iter().map(|(j, t)| (place(*j), t.clone())).collect(),
                            current: current.clone(),
                            last_effective: last_effective.map(place),
                            prev,
                            laid: laid[..$n].iter().copied().collect(),
                            run: run.clone(),
                            bare: bare.min($n),
                        };
                        let paid = Paid::of(node);
                        state.keep_write_fold(&home, fk.clone(), fold, &effect, paid.clone());
                        return Some((home, fk, effect, paid));
                    }
                    None
                })
            };
        }
        for (k, (i, d)) in deltas.into_iter().enumerate().skip(start) {
            if k == laid.len() {
                let _ = keep!(laid.len());
            } else if marks.last() == Some(&k) {
                marks.pop();
                // One the read passes on its way is taken up again at once,
                // as another read of it would.
                if let Some((home, fk, effect, paid)) = keep!(k) {
                    cost_frame = Some(crate::util::query_budget::open_frame());
                    state.push_effect(Some(q));
                    state.replay_hit(Some(q), &effect, Taint::CLEAN);
                    if paid.serve() {
                        shared = Some((home, fk));
                    } else {
                        state.pop_effect(Some(q));
                        cost_frame = None;
                    }
                }
            }
            #[cfg(test)]
            WRITES_LAID.with(|c| c.set(c.get() + 1));
            let WitnessPayload::Extend(x) = &d.payload else { unreachable!("filtered above") };
            // A call's write through an alias is no write where its callee
            // writes no argument it is handed.
            let mut waits = Calls::default();
            if let Some(call) = &x.written_by {
                let ends = self.expr_ends(bag, q, state, call, EndsAsk::ArgWrites);
                waits = waits_of(bag, q, std::slice::from_ref(call), EndsAsk::ArgWrites);
                if ends.is_some_and(|e| !e.contains(super::types::Ends::WRITES_ARGS)) {
                    continue;
                }
            }
            let mut at = d.span.start;
            // An escape opens what the place holds where it is read, and
            // never keeps a kind its site gave it: past a region holding at
            // the escape (a narrowing, a write held to a block) it lays over
            // what stands there instead, read without it. Only where no other
            // write lands in between, whose order it would change.
            let mut skip = None;
            if let Some(p) = point.filter(|p| p.skips.is_none() && moves(d)) {
                if others.last_closed(at, p.at).is_some() && !delta_sites.iter().any(|&s| at < s && s <= p.at) {
                    let e = p.at;
                    skip = Some(Span { start: at, end: at });
                    at = e;
                }
            }
            let fresh = match prev {
                None => true,
                Some(prev) => skip.is_some() || (temporal && others.boundary(prev, at)),
            };
            if fresh {
                run = None;
                if let (Some(t), Some(j)) = (current.take(), last_effective.take()) {
                    grown.push((j, beside(t, &passes)));
                }
                current = match self.extension_base(bag, q, state, raw, &grown, at, skip, if reset.is_none_or(|r| r <= at) { &uses } else { &[] }) {
                    Ok((base, under)) => {
                        passes = under;
                        base
                    }
                    // Untyped until the loop's passes say what stands here.
                    Err(LoopPass) => {
                        own_read = true;
                        passes = None;
                        last_effective = Some(i);
                        Some(InferredType::Unknown)
                    }
                };
            }
            prev = Some(at);
            // A place's write grows the shape standing under it and nothing
            // else; a slot's may create the slot's value.
            if temporal && !current.as_ref().is_some_and(super::takes_writes) {
                continue;
            }
            let value = x.value.as_ref().and_then(|v| self.laid_value(bag, q, state, &x.hops, current.as_ref(), v));
            // A right side put off that is no expression carries the read's
            // point (`laid_value`).
            own_read |= matches!(&value, Some(InferredType::Lazy(l)) if matches!(l.parts(), super::Parts::One(l) if !matches!(l.expr, WitnessAttachment::Expr(_))));
            // Typing it may have settled a name the value under it holds.
            if let Some(base) = &mut current {
                state.settle_in_hand(base, order);
            }
            if let (true, true, Some(call), Some(base)) = (temporal, x.weak, waits.only(), current.as_mut()) {
                let known = run.as_ref().and_then(|r| r.parts.iter().position(|p| p.hops == x.hops && p.how == x.how && p.value == value));
                let laid = match (known, &mut run) {
                    // One more call of a part: every part again, over what
                    // stood before the first.
                    (Some(k), Some(r)) => {
                        r.parts[k].on.push(call);
                        *base = r.under.clone();
                        &r.parts[..]
                    }
                    (_, r) => {
                        if !r.as_ref().is_some_and(|r| r.takes(&x.hops, &value)) {
                            *r = Some(HeldRun { under: base.clone(), parts: Vec::new() });
                        }
                        let parts = &mut r.as_mut().expect("just set").parts;
                        parts.push(HeldPart { hops: x.hops.clone(), how: x.how, value, on: Calls::from_iter([call]) });
                        &parts[parts.len() - 1..]
                    }
                };
                for part in laid {
                    let held = held_under(super::solver::engine::Question::HoldsIfAny(part.on.clone()), Default::default(), part.value.clone());
                    let mut next = base.clone();
                    if super::mutation_extension::extend_in_place_typing(&mut next, &part.hops, Some(&held), part.how, order, Some(&mut |l| self.force_lazy(bag, q.context, state, l))) {
                        *base = crate::model::file_analysis::join(base, &next, order);
                        last_effective = Some(i);
                    }
                }
                continue;
            }
            run = None;
            let value = held_if(waits, Default::default(), value);
            if !temporal {
                slot_writes.add(&x.hops, value, i);
                continue;
            }
            let Some(base) = current.as_mut() else {
                continue;
            };
            let changed = match x.weak {
                // What the write leaves, joined with what stood: a
                // write that replaces with a value nothing names leaves
                // the top beside the old value.
                true => {
                    let mut next = base.clone();
                    super::mutation_extension::extend_in_place_typing(&mut next, &x.hops, value.as_ref(), x.how, class_order(q), Some(&mut |l| self.force_lazy(bag, q.context, state, l))) && {
                        *base = crate::model::file_analysis::join(base, &next, class_order(q));
                        true
                    }
                }
                false => super::mutation_extension::extend_in_place_typing(base, &x.hops, value.as_ref(), x.how, class_order(q), Some(&mut |l| self.force_lazy(bag, q.context, state, l))),
            };
            if changed {
                last_effective = Some(i);
            }
        }
        if !temporal {
            let from = current.clone().or_else(|| slot_writes.makes_a_named_key().then_some(InferredType::Never));
            if let Some((slot, last)) = slot_writes.laid_on(from.as_ref(), order) {
                // Over values with no unknown in them the slot is a system of
                // its own.
                let slot = match super::solver::engine::holds_frame_open_above(u32::MAX, &slot) {
                    true => slot,
                    false => state.solve_own(self, bag, slot, q),
                };
                // Writes that leave what stood say nothing.
                if current.as_ref() != Some(&slot) {
                    last_effective = Some(last);
                    current = Some(slot);
                }
            }
        }
        let _ = keep!(laid.len());
        if let (Some(t), Some(j)) = (current, last_effective) {
            grown.push((j, beside(t, &passes)));
        }
        grown
    }

    /// A kept fold taken up by a read over `raw` whose deltas begin with the
    /// fold's: when it was laid over the same witnesses up to the last of
    /// them, and the asker's budget affords what laying them cost.
    /// The grown shapes and the last effective write come back as indices
    /// into this read's `raw`.
    fn resume_write_fold(
        &self,
        raw: &[&Witness],
        places: &[Option<usize>],
        sites: &[Point],
        bare: usize,
        (fold, effect, paid): KeptWriteFold,
    ) -> Option<ResumedWriteFold> {
        let n = fold.laid.len;
        if n == 0 || fold.bare != bare.min(n) || write_fold_seen(raw, places, sites[n - 1]) != fold.seen {
            return None;
        }
        let index: super::QueryMap<usize, usize> = places.iter().enumerate().filter_map(|(i, at)| Some(((*at)?, i))).collect();
        let grown = fold.grown.iter().map(|(a, t)| Some((*index.get(a)?, t.clone()))).collect::<Option<Vec<_>>>()?;
        let last_effective = match fold.last_effective {
            Some(a) => Some(*index.get(&a)?),
            None => None,
        };
        if !paid.serve() {
            return None;
        }
        Some(ResumedWriteFold { fold, effect, grown, last_effective })
    }

    /// The value a write stores, read where the write is folded. The
    /// right-hand side is an expression, so it reads every place in it at its
    /// own point: one that reads the place it writes (`$n->{t} = $n`) reaches
    /// this write again, a cycle that answers the name of the value being
    /// solved, so the place holds itself.
    fn written_value(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        v: &super::WrittenValue,
    ) -> Option<InferredType> {
        use super::WrittenValue;
        let value = |att: &WitnessAttachment, state: &mut QueryState| self.operand(bag, q, state, Point::default(), att).map(Operand::handed_on);
        match v {
            WrittenValue::ByAnother(v) => return self.written_value(bag, &q.uncalled(), state, v),
            WrittenValue::Of(v) => value(v, state),
            WrittenValue::ValuesOf(list) => {
                let t = value(list, state)?;
                match t.names_a_pass() {
                    true => self.read_step(bag, q, state, t, &ProjectionStep::Deref { hash: false }),
                    false => Some(t.dereferenced(false).unwrap_or(t)),
                }
            }
            WrittenValue::Slot { list, slot } => {
                let t = value(list, state)?;
                self.read_step(bag, q, state, t, &ProjectionStep::Slot(*slot))
            }
            WrittenValue::List(entries) => {
                let entries = entries.iter().map(|e| (value(&e.value, state).unwrap_or(InferredType::Unknown), e.gives)).collect();
                Some(InferredType::listed(entries, crate::model::file_analysis::ListForm::Values, class_order(q)))
            }
        }
        .map(InferredType::stored)
    }

    /// What a write lays in the slot it names: its right side as a term
    /// (`LazyRhs`), typed only when a read opens the slot, or typed now where
    /// the write's value decides structure (`docs/adr/lazy-right-sides.md`).
    /// Typed now: a write that moves positions or names keys by its value
    /// (push, merge, splice) or joins what a list repeats, any write a solver
    /// system holds by name (onto a pass, or under a binder that names one),
    /// which the system takes whole, and a right side the bag states outright.
    fn laid_value(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        hops: &[crate::model::file_analysis::WriteKey],
        base: Option<&InferredType>,
        v: &super::WrittenValue,
    ) -> Option<InferredType> {
        use crate::model::file_analysis::WriteKey;
        if let super::WrittenValue::ByAnother(v) = v {
            return self.laid_value(bag, &q.uncalled(), state, hops, base, v);
        }
        let slot_leaf = matches!(hops.last(), Some(WriteKey::Hash(_) | WriteKey::Index(_) | WriteKey::AnyKey));
        let solved = || {
            base.is_some_and(InferredType::names_a_pass)
                || q.keyed().receiver.as_ref().is_some_and(InferredType::names_a_pass)
                || q.keyed().args.iter().any(InferredType::names_a_pass)
        };
        let (expr, slot) = match v {
            super::WrittenValue::Of(v) if slot_leaf => (v, None),
            super::WrittenValue::Slot { list, slot } if slot_leaf => (list, Some(*slot)),
            _ => return self.written_value(bag, q, state, v),
        };
        // One that joins what a list repeats is one kind among those, and put
        // off it would be one more for each write.
        let joins = || {
            let hops: Vec<_> = hops.iter().map(crate::model::file_analysis::solver_write_hop).collect();
            base.is_some_and(|b| !b.has_slot_of_its_own(&hops))
        };
        // A right side the bag states outright (a literal) has no chase to
        // put off.
        let stated = || {
            let ws = bag.for_attachment(expr);
            !ws.is_empty() && ws.iter().all(|w| matches!(w.payload, WitnessPayload::InferredType(_)))
        };
        if joins() || solved() || stated() {
            return Some(slot_value(self.written_value(bag, q, state, v)));
        }
        // The term carries the binders it reads under, so the answer laying
        // it depends on all of them.
        // An expression reads each place in it at its own point, whoever asks,
        // so its term carries that one: every read of the place lays the same
        // term, and shares the fold that laid it.
        let point = match expr {
            WitnessAttachment::Expr(at) => Some(ReadPoint::position(at.start)),
            _ => q.askers_point(),
        };
        let (receiver, args) = (q.receiver().clone(), q.args().clone());
        let file = state.lazy_files.entry(bag.id()).or_insert_with(|| q.context.and_then(|c| c.file).map(std::sync::Arc::from)).clone();
        Some(InferredType::Lazy(super::RightSides::from(super::LazyRhs {
            bag: bag.id(),
            file,
            expr: expr.clone(),
            slot,
            point,
            arity: ArgCount::NoCall,
            demand: None,
            receiver,
            args,
            opened: false,
            past: Default::default(),
        })))
    }

    /// What `bless` makes in a body a call entered: an object of the class
    /// its witness states, holding what the call put in it
    /// (`docs/adr/object-insides.md`). A slot the body fills with something
    /// it was handed holds what this body writes to it, under this call: no
    /// other code of the file writes there (`WitnessBag::handed_members`). The
    /// other slots are the same for every object of the class, so the object
    /// says nothing of them and its class answers.
    fn blessed(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, w: &Witness, held: &WitnessAttachment, class: &WitnessPayload) -> Option<InferredType> {
        use super::solver::engine as eng;
        use crate::model::file_analysis::{Held, KeyRest, ListForm, SharedKeys};
        let of = Witness { payload: class.clone(), ..w.clone() };
        let class = self.materialize_raw(bag, q, state, vec![&of], true).into_iter().find_map(|w| match w.payload {
            WitnessPayload::InferredType(t) => Some(t.into_handed_on()),
            _ => None,
        })?;
        let (Some(ctx), Some(sid), false) = (q.context, q.arg_shape().bound_in(bag), q.identity()) else { return Some(class) };
        let handed = bag.handed_members(ctx.scopes, sid);
        let taken = bag.blesses_taken(ctx.scopes, held);
        if handed.is_empty() && !taken {
            return Some(class);
        }
        // A sub outside any package writes the slots of what it is given.
        let Some(home) = ctx.symbols.get(sid.0 as usize).and_then(|s| s.package.clone()) else { return Some(class) };
        crate::util::ghost_stats::count("object.made");
        let space = super::reducers::member_spaces(q).values;
        let slot = |state: &mut QueryState, name: &str| {
            let slot = Box::new(WitnessAttachment::holds_of(home.clone(), space, name.to_string()));
            let att = WitnessAttachment::WrittenAsCalled { slot, callable: sid, every: true };
            let read = self.query_rec(bag, &q.derive(&att).at(None).uncounted().with_args(q.args().clone()), state).handed_on();
            read
        };
        let mut keys: Vec<(String, Option<Held>)> = Vec::new();
        let open = self.is_touched(bag, q, state, ctx.scopes, None);
        let setter = |state: &mut QueryState, name: &str| {
            open || bag.has_setter(&WitnessAttachment::holds_of(home.clone(), space, name.to_string())) || self.is_touched(bag, q, state, ctx.scopes, Some(name))
        };
        for (_, name) in handed.iter().filter(|(at, _)| *at == space) {
            let settable = setter(state, name);
            if let Some(t) = slot(state, name).and_then(|t| settable_as(settable, t, class_order(q))) {
                keys.push((name.clone(), Some(Held::new(t))));
            }
        }
        // One blessed again holds what it held.
        let given = taken.then(|| self.operand(bag, q, state, w.span.start, held)).flatten().map(|given| match given {
            Operand::Known(InferredType::Object { inside, .. }) => Operand::of(inside.open().into_owned()),
            given => given,
        });
        // Which slots a value still waited for brings is not known, so all
        // the file has something to say of are looked at now.
        let brought: std::collections::BTreeSet<String> = match &given {
            Some(Operand::Known(InferredType::HashWithKeys { keys, .. })) => keys.iter().map(|(name, _)| name.clone()).collect(),
            Some(Operand::Waits(_)) => bag.slots_spoken_of(ctx.scopes, sid, &home, space),
            Some(Operand::Known(_)) | None => Default::default(),
        };
        let said = brought.into_iter().map(|name| {
            let said = match handed.iter().any(|(_, n)| *n == name) || bag.replaced_later(ctx.scopes, &name) {
                true => eng::SaidOfSlot::Replaced,
                false => eng::SaidOfSlot::Stands { also: slot(state, &name), settable: setter(state, &name) },
            };
            (name, said)
        });
        let said = said.filter(|(_, s)| *s != eng::SaidOfSlot::Stands { also: None, settable: false }).collect();
        keys.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let inside = InferredType::HashWithKeys { keys: SharedKeys::new(keys.clone()), rest: Some(KeyRest::unknown()), form: ListForm::Ref };
        let mut made = eng::Made { home, space, inside, taken: None };
        let later = |made| eng::AuxOp::Blessed(Box::new(eng::BlessedAs { made, cases: Vec::new() }));
        match given {
            Some(Operand::Waits(held)) => {
                return Some(held.then(class, |held| {
                    made.taken = Some(Box::new(eng::Taken { held, said, open }));
                    later(made)
                }));
            }
            Some(Operand::Known(held @ InferredType::HashWithKeys { .. })) => made.taken = Some(Box::new(eng::Taken { held, said, open })),
            Some(Operand::Known(_)) | None if keys.is_empty() => return Some(class),
            Some(Operand::Known(_)) | None => {}
        }
        // Which class it is, or what the files of its other classes do to
        // it, is the reader's to say where this run asks no index.
        let left = || ctx.index.answering().is_none() && ctx.index.holds_exits() && classes_run_on(ctx, &class, &made.home).len() > 1;
        Some(match eng::may_be_unsolved(&class) || left() {
            true => eng::mint_aux(class, later(made)),
            false => self.object_made(q, class, made),
        })
    }

    /// Whether code of the file may leave the slot `name` of an object other
    /// than it was made, by a write that does not say with what
    /// (`WitnessBag::touches`); `None` asks for the writes that name no slot.
    fn is_touched(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, scopes: &crate::model::file_analysis::Nested<crate::model::file_analysis::Scope>, name: Option<&str>) -> bool {
        bag.touches(scopes, name).any(|t| match &t.by {
            None => true,
            Some(call) => self.expr_ends(bag, q, state, call, EndsAsk::ArgWrites).is_some_and(|e| e.contains(super::types::Ends::WRITES_ARGS)),
        })
    }

    /// The object of `class` a constructor made: it holds what was put in it,
    /// less each slot the code of a file of one of its classes replaces (a
    /// child's method, one the constructor's class inherits, or one a second
    /// file gives it), which is the class's affair again
    /// (`WitnessBag::replaced_later`), and opens each one an accessor of
    /// theirs sets (`settable_as`).
    fn object_made(&self, q: &ReducerQuery, class: InferredType, made: super::solver::engine::Made) -> InferredType {
        use crate::model::file_analysis::{Held, InferredType as T};
        let super::solver::engine::Made { home, space, inside, taken } = made;
        let (Some(ctx), T::HashWithKeys { keys, rest, form }) = (q.context, inside) else { return class };
        let mut kept: Vec<_> = keys.iter().cloned().chain(taken.map_or(Vec::new(), |t| brought_by(*t, class_order(q)))).collect();
        kept.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let keys = crate::model::file_analysis::SharedKeys::new(kept.clone());
        if let Some(idx) = ctx.index.answering() {
            let contents = container_of(ctx.containers, &class, class_order(q)).map(|c| c.holds.as_str());
            for c in classes_run_on(ctx, &class, &home).iter() {
                for (file, names) in files_naming(idx, c, &keys) {
                    let touched = |name: Option<&str>| file.witnesses.touches(&file.scopes, name).any(|t| t.by.is_none());
                    let any = touched(None);
                    // What a class is declared a container of is its own to
                    // say: a write that names no slot takes none of it.
                    let any = |name: &str| any && contents != Some(name);
                    kept.retain_mut(|(name, held)| {
                        if !names.contains(name) {
                            return true;
                        }
                        let slot = WitnessAttachment::holds_of(c.clone(), space, name.clone());
                        let value = held.as_ref().map(|t| t.open().into_owned());
                        *held = value.and_then(|t| settable_as(any(name) || file.witnesses.has_setter(&slot) || touched(Some(name)), t, class_order(q))).map(Held::new);
                        held.is_some() && !file.witnesses.replaced_later(&file.scopes, name)
                    });
                }
            }
        }
        if kept.is_empty() {
            return class;
        }
        crate::util::ghost_stats::count("object.kept");
        T::object_with(class, Held::new(T::HashWithKeys { keys: crate::model::file_analysis::SharedKeys::new(kept), rest, form }))
    }

    /// The right sides of a slot typed, as one join: where a half of them
    /// ends follows their digests, so only the whole is widened.
    fn force_lazy(&self, bag: &WitnessBag, ctx: Option<&BagContext>, state: &mut QueryState, sides: &super::RightSides) -> InferredType {
        let typed = self.right_sides(bag, ctx, state, sides);
        match ctx {
            Some(order) => crate::model::file_analysis::joined_whole(typed, order),
            None => crate::model::file_analysis::joined_whole(typed, &crate::model::file_analysis::Unordered),
        }
    }

    /// The join of `sides`, not yet widened (`join_step`). More than one is a
    /// question of its own, asked once however many reads open the slot: a
    /// right side that comes back to the slot while it is typed (`$h->{k} =
    /// f(..)->{k}` in `f`) meets the question open, and names it.
    fn right_sides(&self, bag: &WitnessBag, ctx: Option<&BagContext>, state: &mut QueryState, sides: &super::RightSides) -> InferredType {
        match sides.parts() {
            super::Parts::One(l) => self.force_one(bag, ctx, state, l),
            super::Parts::Both(..) => {
                // As the cycle guard meets any question of a body, whatever
                // the call the body is walked for (`VisitedKey`): the set a
                // recursive call reads is the one its caller is typing.
                let place = (bag.id(), sides.sites());
                let open = state.sides_open.get(&place).cloned();
                let all = WitnessAttachment::RightSides(open.clone().unwrap_or_else(|| sides.clone()));
                let q = ReducerQuery::new(&all, ctx).forced();
                if open.is_none() {
                    state.sides_open.insert(place, sides.clone());
                }
                let typed = slot_value(self.query_rec(bag, &q, state).handed_on());
                if open.is_none() {
                    state.sides_open.remove(&place);
                }
                typed
            }
        }
    }

    /// A lazy right side typed: the query the eager lay makes
    /// (`written_value`), under the binders it was laid with, forcing what it
    /// answers in its own frame. A system closing in one file closes over the
    /// equations and remembered answers of every other the query is in, so a
    /// term is met outside its file, and typed in it.
    fn force_one(&self, bag: &WitnessBag, ctx: Option<&BagContext>, state: &mut QueryState, l: &super::LazyRhs) -> InferredType {
        if l.bag != bag.id() {
            let index = ctx.and_then(|c| c.index.answering());
            let there = index.zip(l.file.as_deref()).filter(|_| state.asked_bag != Some(l.bag));
            if let Some((idx, file)) = there.and_then(|(idx, f)| Some((idx, indexed_copy(idx, f)?))) {
                let own = |fa: &std::sync::Arc<crate::model::file_analysis::FileAnalysis>| fa.witnesses.id() == l.bag;
                // The copy that laid it where the index still has it: the
                // enriched one, or the file's, which any later decode of the
                // file stands for.
                let raw = idx.bag_present(&file);
                let enriched = (!own(&raw) && idx.serves_enriched()).then(|| idx.enriched_present(&file)).filter(own);
                let full = enriched.unwrap_or(raw);
                let l = super::LazyRhs { bag: full.witnesses.id(), ..l.clone() };
                return self.force_one(&full.witnesses, Some(&full.bag_context_reading(super::IndexReads::new(Some(idx)))), state, &l);
            }
            debug_assert!(false, "a lazy right side crossed its bag unforced");
            crate::util::ghost_stats::count("lazy_rhs.foreign_bag");
            return InferredType::Unknown;
        }
        crate::util::ghost_stats::count("lazy_rhs.forced");
        #[cfg(test)]
        if let WitnessAttachment::Expr(span) = &l.expr {
            super::lazy::FORCED.with(|rows| rows.borrow_mut().insert(span.start.row));
        }
        let fq = ReducerQuery::new(&l.expr, ctx)
            .at(l.point)
            .as_asked(l.arity, l.demand, l.args.clone())
            .with_receiver(l.receiver.clone())
            .forced();
        let t = self.query_rec(bag, &fq, state).handed_on();
        let t = match (t, l.slot) {
            (Some(t), Some(n)) => self.read_step(bag, &fq, state, t, &ProjectionStep::Slot(n)),
            (t, _) => t,
        };
        if t.is_none() {
            crate::util::ghost_stats::count("lazy_rhs.forced_nothing");
        }
        let mut t = slot_value(t).stored();
        for by in meets_of(l.past.iter().copied()) {
            // As a step, which a value still being solved takes as a term.
            t = self.read_step(bag, &fq, state, t, &ProjectionStep::Admits(by)).unwrap_or(InferredType::Unknown);
        }
        if l.opened {
            super::mutation_extension::extend_in_place(&mut t, &[crate::model::file_analysis::WriteKey::Unknown], None, Lands::default(), class_order(&fq));
        }
        t
    }

    /// `t` as it leaves its bag for a reader that reads `reads` of it: with
    /// no lazy right side in it. The reader is told the class of an object, not
    /// what it holds, so nothing it holds is typed for that; one reading more
    /// than the class is told what is in a container.
    pub(super) fn force_leaving(&self, bag: &WitnessBag, ctx: Option<&BagContext>, state: &mut QueryState, t: InferredType, reads: Reads) -> InferredType {
        let told = |t: InferredType| match reads {
            Reads::Whole | Reads::Under(_) => containers_told(t, ctx),
            Reads::Keys | Reads::Top | Reads::Kind | Reads::Unblessed => t.classes_alone(order_in(ctx)),
        };
        let t = told(t);
        let t = match reads {
            Reads::Whole => self.force_all(bag, ctx, state, t),
            Reads::Keys | Reads::Top | Reads::Kind | Reads::Unblessed => drop_slot_lazies(self.force_top(bag, ctx, state, t), order_in(ctx)),
            Reads::Under(keys) => force_under(t, keys, order_in(ctx), &mut |l| self.force_lazy(bag, ctx, state, l)),
        };
        told(t)
    }

    /// `t` as it goes to a chase over another bag: no lazy right side of
    /// this one left in it, nor in the set-aside equations its names reach,
    /// which that chase may close and read in its own bag.
    fn force_crossing(&self, bag: &WitnessBag, ctx: Option<&BagContext>, state: &mut QueryState, t: InferredType) -> InferredType {
        use super::solver::engine as eng;
        let t = self.force_all(bag, ctx, state, t);
        loop {
            // Typing one can file equations with right sides of their own.
            let lazies = eng::lazies_reached(&t);
            if lazies.is_empty() {
                return t;
            }
            let typed: Vec<(InferredType, InferredType)> = lazies.into_iter().map(|l| (InferredType::Lazy(l.clone()), self.force_lazy(bag, ctx, state, &l))).collect();
            eng::read_reached(&t, order_in(ctx), &|n| typed.iter().find(|(l, _)| l == n).map(|(_, v)| v.clone()));
        }
    }

    /// An argument as another file's chase takes it: no term of the
    /// asker's bag leaves it. A lazy right side is typed (`force_all`); a
    /// part the asker is still solving reads `…`, the top, so the callee's
    /// answer is one per key, shared by every call, and never a system
    /// over the asker's unknowns. Answers are monotone in their arguments,
    /// so the cut answer is at least the solved one. The receiver is
    /// handed as passed: it picks the callee.
    pub(super) fn arg_leaving(&self, bag: &WitnessBag, ctx: Option<&BagContext>, state: &mut QueryState, t: InferredType) -> InferredType {
        let t = self.force_all(bag, ctx, state, t);
        if t.passes_named().is_empty() {
            return t;
        }
        crate::util::ghost_stats::count("handed.arg_cut");
        t.rewrite_marked(NodeMark::Pass, order_in(ctx), &mut |_| None, &mut |n| matches!(n, InferredType::Pending { .. }).then_some(InferredType::Unknown)).unwrap_or(t)
    }

    /// `t` with every lazy right side in it typed. A spent budget leaves
    /// none standing: the value reads the top (`opened`).
    pub(super) fn force_all(&self, bag: &WitnessBag, ctx: Option<&BagContext>, state: &mut QueryState, t: InferredType) -> InferredType {
        if !t.holds_lazy() {
            return t;
        }
        let addr = match &t {
            InferredType::HashWithKeys { keys, .. } => Some(keys.addr()),
            InferredType::Sequence(seq) => Some(seq.slots().addr()),
            _ => None,
        };
        if let Some((_, out)) = addr.and_then(|a| state.forced.get(&a)).filter(|(input, _)| *input == t) {
            return out.clone();
        }
        let out = self.force_each(bag, ctx, state, t.clone());
        // An answer that still names a pass is the pass's so far: a later
        // force may meet it settled.
        if let Some(a) = addr.filter(|_| !out.names_a_pass()) {
            state.forced.insert(a, (t, out.clone()));
        }
        out
    }

    fn force_each(&self, bag: &WitnessBag, ctx: Option<&BagContext>, state: &mut QueryState, t: InferredType) -> InferredType {
        force_each_with(t, order_in(ctx), &mut |l| self.force_lazy(bag, ctx, state, l))
    }

    /// `t` with the lazy right sides it IS typed (a read that opened a
    /// slot): those at its top, through the wrappers a slot read adds, and
    /// none held inside a container.
    fn force_top(&self, bag: &WitnessBag, ctx: Option<&BagContext>, state: &mut QueryState, t: InferredType) -> InferredType {
        force_top_with(t, order_in(ctx), &mut |l| self.force_lazy(bag, ctx, state, l))
    }

    /// Each grown shape as the witness standing at its delta, on the place
    /// read, in source order.
    fn grown_witnesses(
        att: &WitnessAttachment,
        raw: &[&Witness],
        grown: &[(usize, InferredType)],
    ) -> Vec<(usize, Witness)> {
        let mut out: Vec<(usize, Witness)> = grown
            .iter()
            .map(|(i, t)| {
                let w = raw[*i];
                let grown = Witness {
                    attachment: att.clone(),
                    source: w.source.clone(),
                    payload: WitnessPayload::InferredType(BagType::of(t.clone())),
                    span: w.span,
                };
                (*i, grown)
            })
            .collect();
        out.sort_by_key(|(i, w)| (w.span.start, *i));
        out
    }

    /// `raw` with its deltas dropped and the grown shapes in, all in source
    /// order — borrowed, so the witnesses a read takes as they are are never
    /// copied.
    ///
    /// The fold takes the latest of two values in list order, and a bag's
    /// order is not its source's: the build pushes a join or a delta after
    /// the walk's facts whatever its line, and an enrichment-time delta after
    /// the build's. In bag order an older value could outrank a newer one
    /// (`bless $o, $class` past a write to `$o` or a join of it). At one site
    /// a grown shape comes last, being made from what stands there: of a
    /// place's facts over one region it is the value, and what it grew from
    /// is no arm beside it.
    fn splice_grown<'w>(raw: &[&'w Witness], grown: &'w [(usize, Witness)]) -> Vec<&'w Witness> {
        let grew = |w: &Witness| {
            w.attachment.is_temporal()
                && (w.payload.binds_value() || matches!(w.payload, WitnessPayload::Edge(_)))
                && grown.iter().any(|(_, g)| g.span == w.span)
        };
        let mut out: Vec<&Witness> =
            raw.iter().copied().filter(|w| !matches!(w.payload, WitnessPayload::Extend(_)) && !grew(w)).collect();
        out.extend(grown.iter().map(|(_, w)| w));
        out.sort_by_key(|w| w.span.start);
        out
    }

    /// The value standing under a segment's first delta at `at`: what a read
    /// there answers from every other witness of the place plus the shapes
    /// earlier segments grew. A `Holds` member reads its whole value, the class
    /// ladder included, since the slot's other writes may live elsewhere.
    /// Beside it, the passes that value may be, by name.
    ///
    /// The base is asked under the receiver the write was: asked without
    /// one it is another question, which meets no frame of the loop or the
    /// callable it sits in on the path and solves each again beneath it.
    fn extension_base(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        raw: &[&Witness],
        grown: &[(usize, InferredType)],
        at: Point,
        skip: Option<Span>,
        uses: &[Use],
    ) -> Result<(Option<InferredType>, Option<InferredType>), LoopPass> {
        let grown = Self::grown_witnesses(q.attachment, raw, grown);
        // The same place in the same body: read under the body's arguments, or
        // a parameter under it reads unbound and the frame answers twice.
        let base_q = q.derive(q.attachment).uncounted();
        let base_q = match q.attachment.is_temporal() {
            true => {
                let before = Some(ReadPoint { at, skips: skip.or_else(|| q.point().and_then(|p| p.skips)) });
                base_q.for_part(bag.part_before(q.attachment, q.part(), q.point(), before)).at(before)
            }
            false => base_q.for_part(q.part().clone()),
        };
        // The base has no frame of its own on the path (it is this frame's
        // attachment again), so it is read in this one.
        let answer = state.asking(&base_q, |state| {
            let materialized = {
                self.materialize_reaching(bag, &base_q, state, Self::splice_grown(raw, &grown))
            };
            match self.reduce_materialized(&materialized, &base_q) {
                ReducedValue::None => ClassLadder::of(q.attachment)
                    .and_then(|ladder| self.class_fallback(bag, &base_q, state, &ladder, None)),
                v => Some(v),
            }
        });
        let answer = match uses {
            [] => answer,
            _ => match meet_all(uses, q, answer.unwrap_or(ReducedValue::None)) {
                ReducedValue::None => None,
                v => Some(v),
            },
        };
        let cut = state.low_cut;
        // A cycle closing at the loop head the write is inside stands under
        // it as nothing yet: the read is untyped, and the head's passes say
        // what it holds (`close_recurring`).
        let Some(answer) = answer else { return Ok((None, None)) };
        // Only a loop head's pass: a callable's own frame closes over the
        // grown arm by name. One the solver holds stands: the write is an
        // operation on the name, an aux unknown.
        match &answer {
            ReducedValue::Type(InferredType::Pending { pass }) if state.open_joins.last() == Some(&cut) && !super::solver::engine::solves(*pass) => {
                crate::model::file_analysis::asked_unsolved_at(*pass, "loop_head_read");
                return Err(LoopPass);
            }
            ReducedValue::Type(_) | ReducedValue::Effects(_) | ReducedValue::None => {}
        }
        Ok(match answer {
            ReducedValue::Type(t) => {
                // A body made earlier that may run before the write (a
                // closure) may have written the place: the write lays over
                // what the read there gives, which joins it in.
                // One that holds no type leaves the place untyped.
                let t = match q.attachment.is_temporal() {
                    true => self.join_may_be(bag, &base_q, Some(t), state),
                    false => Some(t),
                };
                match t {
                    Some(t) => {
                        let passes = t.passes_standing();
                        (t.standing(class_order(q)), passes)
                    }
                    None => (None, None),
                }
            }
            ReducedValue::Effects(_) | ReducedValue::None => (None, None),
        })
    }

    /// The first reducer's answer over an already-materialized list.
    fn reduce_materialized(&self, materialized: &[Witness], q: &ReducerQuery) -> ReducedValue {
        for r in &self.reducers {
            let claimed: Vec<&Witness> = materialized.iter().filter(|w| r.claims(w)).collect();
            if claimed.is_empty() {
                continue;
            }
            let v = r.reduce(&claimed, q);
            if v != ReducedValue::None {
                return v;
            }
        }
        ReducedValue::None
    }

    /// What an edge of the witness `w` resolves to, as `q` reached it.
    #[allow(clippy::too_many_arguments)]
    fn chase_edge(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        w: &Witness,
        target: &WitnessAttachment,
        read: Option<ReadPoint>,
        sole_witness: bool,
        state: &mut QueryState,
    ) -> Option<InferredType> {
        match (target, q.context) {
            (
                WitnessAttachment::Variable { name, scope },
                Some(ctx),
            ) => {
                // Narrowing point: an edge reached FROM a positioned
                // expression (a variable read recorded at `Expr(span)`)
                // resolves the slot at the read's own location, so a
                // flow-sensitive guard refines it only inside the
                // guard's region (docs/adr/flow-narrowing.md). Other
                // edge sources have no read position; the scope end is
                // the standing temporal approximation.
                let point = read.unwrap_or_else(|| ReadPoint::position(scope_point(ctx.scopes, *scope)));
                // Opaque: the read's point picks the binding and the
                // regions that hold there, so the answer is not the
                // edge target's alone.
                self.query_variable_with_visited(
                    bag, ctx, name, *scope, point,
                    Some(q), state,
                )
            },
            (WitnessAttachment::Place(place), Some(ctx)) if place.is_variable() => {
                {
                    // A read recorded at `Expr(span)` holds what the
                    // variable holds at the read.
                    let point = match q.attachment {
                        // A join's arm holds what the place holds
                        // where the arm leaves.
                        WitnessAttachment::Join { .. } => Some(ReadPoint::position(w.span.start)),
                        _ => read.or_else(|| binding_scope_end(ctx, &place.root).map(ReadPoint::position)),
                    };
                    if let WitnessAttachment::Join { place: of_place, role: super::JoinRole::Writes, .. } = q.attachment {
                        if **of_place == **place {
                            self.read_call_chain_earliest_first(bag, ctx, q, place, w.span.start, state);
                        }
                    }
                    self.query_variable_place(bag, ctx, place, point, Some(q), state)
                }
            }
            _ => {
                // A `Member{package,..}` reached through an edge is
                // a fresh method dispatch: its receiver is that call's
                // invocant (`class`), so a fluent `ReturnExpr(Receiver)`
                // substitutes the dispatch class — not whatever the outer
                // query carried. Mirrors `query_sub_return_type`'s
                // `effective_receiver`. The exception is an inheritance
                // hop (`Member{child} → Edge(Member{parent})`):
                // there the source is itself a `Member`, and the
                // child's receiver must carry through so an inherited fluent
                // accessor returns the child, not where `has` was declared.
                let redispatched = matches!(
                    target,
                    WitnessAttachment::Member { aspect: MemberAspect::Returns | MemberAspect::Beneath(_), .. }
                ) && !matches!(
                    q.attachment,
                    WitnessAttachment::Member { aspect: crate::model::witnesses::MemberAspect::Returns, .. }
                );
                // An edge is no call: it hands on the receiver it was
                // asked with only to a member that receiver can be an
                // object of (an inherited one). A delegation
                // (`handles => [qw(totals)]`) runs the far member on its
                // own class, not on the delegating object.
                // A free receiver (a stored system's) stands for an
                // object of the class whose member is answered.
                let answering = || match q.attachment {
                    WitnessAttachment::Symbol(sid) => q.context.and_then(|c| c.symbols.get(sid.0 as usize)).and_then(|s| s.package.clone()),
                    WitnessAttachment::Member { owner, .. } => Some(owner.clone()),
                    _ => None,
                };
                let receiver_class = || match q.receiver() {
                    Some(InferredType::Pending { pass }) if super::solver::engine::is_free(*pass) => answering(),
                    r => r.as_ref().and_then(|r| r.class_name()).map(str::to_string),
                };
                let unrelated = |package: &str| {
                    receiver_class().is_some_and(|cn| {
                        let cn = cn.as_str();
                        cn != package && !q.context.is_some_and(|c| is_subclass_of(cn, package, c))
                    })
                };
                let dispatched = match target {
                    WitnessAttachment::Member { owner: package, aspect: MemberAspect::Returns | MemberAspect::Beneath(_), .. }
                        if redispatched || unrelated(package) =>
                    {
                        Some(match unrelated(package) {
                            true => Some(InferredType::ClassName(package.as_str().into())),
                            false => Some(fresh_dispatch_receiver(q.receiver(), package)),
                        })
                    }
                    _ => None,
                };
                let sub_q = q.derive(target).whole_as(q);
                let part = bag.part_met(target, sub_q.part(), None);
                let sub_q = sub_q.for_part(part);
                let sub_q = match &dispatched {
                    // Another class's member runs on an object of its own.
                    Some(recv) => {
                        let args = sub_q.args().on_any();
                        sub_q.with_receiver(self_receiver(recv.clone(), q.context)).with_args(args)
                    }
                    None => sub_q,
                };
                // A join's arm holds what the place holds where
                // the arm leaves, and an expression what it holds at
                // the read, a part of a variable as much as the
                // variable.
                let sub_q = match (q.attachment, target, read) {
                    (WitnessAttachment::Join { .. }, WitnessAttachment::Place(_), _) => {
                        sub_q.at(Some(ReadPoint::position(w.span.start)))
                    }
                    (_, WitnessAttachment::Place(_), Some(at)) => sub_q.at(Some(at)),
                    _ => sub_q,
                };
                // The ONE transparent frame in `materialize`: a lone
                // edge, chased under the query it was reached with,
                // whose answer this frame returns unchanged. A
                // re-dispatch substitutes a different receiver, and
                // a `ReturnExpr::Receiver` at the far end then
                // answers about that receiver rather than the one a
                // `Link` follow would thread.
                let transparent = sole_witness && !redispatched;
                let chase = |state: &mut QueryState| {
                    self.query_rec(bag, &sub_q, state).handed_on().map(|t| match &dispatched {
                        // The call's arguments went down the edge with
                        // it, and count only where Self comes back.
                        Some(recv) => settle_self(state, t, sub_q.keyed().receiver.as_ref(), recv.as_ref(), None, q.args(), class_order(q)),
                        None => t,
                    })
                };
                if transparent {
                    chase(state)
                } else {
                    chase(state)
                }
            }
        }
    }

    /// Each call handed a variable lays a `Writes` join that reads the
    /// variable as it was before the call, so a read past N such calls
    /// recurses N joins deep and, past the depth cap, is cut off unanswered
    /// and remembered nowhere. Reading the place at each earlier call first,
    /// earliest first, leaves each answer in the query's memo, so every join
    /// in the chain recurses one step. The reads are the ones the chain
    /// makes; only their order changes.
    fn read_call_chain_earliest_first(
        &self,
        bag: &WitnessBag,
        ctx: &BagContext,
        q: &ReducerQuery,
        place: &crate::model::file_analysis::Place,
        mut at: Point,
        state: &mut QueryState,
    ) {
        const SHORT: usize = 16;
        // The reads below are the chain's own, earliest first: each finds
        // the one before it answered, so none walks this place's chain again.
        if CALL_CHAIN_READING.with(|c| c.borrow().contains(place)) {
            return;
        }
        let whole = WitnessAttachment::Place(Box::new(place.clone()));
        let ask = |p: Point| asked_from(Some(q), &whole, ctx).at(Some(ReadPoint::position(p)));
        // Only the part of the chain no earlier read answered is read again:
        // the nearest held point answers for everything before it.
        if answer_held(bag, &ask(at), state) {
            return;
        }
        let mut chain: Vec<Point> = Vec::new();
        loop {
            let Some(live) = bag.live_at(&whole, ReadPoint::position(at)) else { break };
            let call_join = live.iter().rev().find_map(|w| match &w.payload {
                WitnessPayload::Edge(j @ WitnessAttachment::Join { place: p, role: super::JoinRole::Writes, .. }) if **p == *place => Some(j),
                _ => None,
            });
            let before = call_join.and_then(|j| {
                bag.iter_attachment(j).find_map(|m| match &m.payload {
                    WitnessPayload::Edge(WitnessAttachment::Place(p)) if **p == *place => Some(m.span.start),
                    _ => None,
                })
            });
            match before {
                Some(b) if b < at => {
                    if answer_held(bag, &ask(b), state) {
                        break;
                    }
                    chain.push(b);
                    at = b;
                }
                _ => break,
            }
        }
        if chain.len() < SHORT {
            return;
        }
        crate::util::ghost_stats::count_by("call_chain.reads", chain.len() as u64);
        let _reading = ChainReading::enter(place);
        for &p in chain.iter().rev() {
            self.query_variable_place(bag, ctx, place, Some(ReadPoint::position(p)), Some(q), state);
        }
    }

    /// What a plugin's `code` answers the call `q` asks for: its sub read
    /// as a sub of another file is, on the receiver, the arguments and the
    /// demand the call has.
    #[inline(never)]
    fn plugin_code(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, asked: &super::Code) -> ReducedValue {
        let Some(ctx) = q.context else { return ReducedValue::None };
        let Some((code, sub)) = ctx.plugin_code.sub(asked.text) else { return ReducedValue::None };
        let receiver = match q.receiver().clone() {
            Some(t) => Some(self.force_crossing(bag, q.context, state, t)),
            None => asked.method_of.clone().map(crate::model::file_analysis::object_of),
        };
        // An argument is handed as the receiver is: the code stands in for a
        // sub of this file, so a name this chase still solves, or leaves to
        // its reader (a free parameter), is one the answer may hold.
        let args = {
            let mut hand = |t: &_| self.force_crossing(bag, q.context, state, Clone::clone(t));
            q.args().map_types(&mut hand).passed_on()
        };
        let code_ctx = BagContext { stands_in: Some((bag, ctx)), ..code.bag_context_reading(ctx.index.for_code()) };
        let sub = Called::looked_up(&code.witnesses, Some(&code_ctx), WitnessAttachment::Symbol(sub));
        // Asked of no call, a method answers as called on its object alone.
        let sub_q = match q.arity_hint() {
            ArgCount::NoCall if receiver.is_some() => q.calling(&sub, super::reducers::PassedArgs::default(), ArgCount::Exactly(0)).with_receiver(receiver),
            _ => q.derive(sub.attachment()).with_values_handed(receiver, args),
        };
        let sub_q = sub_q.at(None).with_context(Some(&code_ctx));
        let t = match (*self.query_rec(&code.witnesses, &sub_q, state).filed()).clone() {
            ReducedValue::Type(t) => ReducedValue::Type(self.force_crossing(&code.witnesses, sub_q.context, state, t)),
            ReducedValue::None | ReducedValue::Effects(_) => ReducedValue::None,
        };
        t
    }

    /// What the calls of this file pass to parameter `index` of `callable`:
    /// every `CallableArgs` site whose argument holds the callable and
    /// whose call is its contract's, joined, with the source of the first.
    /// The callable's own bucket and the unkeyed one are read alike.
    fn received(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        callable: crate::model::file_analysis::SymbolId,
        index: u32,
    ) -> Option<(InferredType, super::types::WitnessSource)> {
        let mut found: Option<(InferredType, super::types::WitnessSource)> = None;
        for bucket in [Some(callable), None] {
            for site in bag.for_attachment(&WitnessAttachment::CallableArgs { callable: bucket }) {
                let WitnessPayload::PassedIn(passed) = &site.payload else { continue };
                let Some(Some(code)) = passed.passes.get(index as usize) else { continue };
                let holds = |t: &InferredType| holds_callable(t, callable, bag, q.context);
                let value = self.handed(bag, q, state, site, passed, code, &holds);
                let Some(ty) = value else { continue };
                found = Some(match found {
                    None => (ty, site.source.clone()),
                    Some((have, source)) => (crate::model::file_analysis::join(&have, &ty, class_order(q)), source),
                });
            }
        }
        found
    }

    /// What `code`, one of the values `passed` says its callee passes, is
    /// where the argument at `site` holds a callable `holds` takes.
    fn handed(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, site: &Witness, passed: &super::types::PassedIn, code: &super::types::Code, holds: &dyn Fn(&InferredType) -> bool) -> Option<InferredType> {
        // Whether a call's argument holds the callable is a question about
        // that argument's value where the call is made: none of the parameter
        // reader's binders (its receiver, its arguments, its point) is one of
        // its binders, and asking under them keys one copy of the answer per
        // reader.
        let site_q = ReducerQuery::new(q.attachment, q.context).for_identity();
        state.asking(&site_q, |state| {
            if !self.passes_to(bag, &site_q, state, site, passed, holds) {
                return None;
            }
            let receiver = passed.receiver.as_ref().map(|(object, _)| object);
            let callee = Callee::Code(code.clone());
            self.invoke(bag, &site_q, state, site.span.start, &callee, receiver, Some(&passed.args), None)
        })
    }

    /// What the callee of the contract at `site` passes the callable `holds`
    /// takes, by place: a place it says nothing of is `None`, and nothing at
    /// all where the site hands it no such callable.
    pub(crate) fn passed_by_contract(&self, bag: &WitnessBag, ctx: &BagContext, site: &Witness, passed: &super::types::PassedIn, holds: &dyn Fn(&InferredType) -> bool) -> Vec<Option<InferredType>> {
        let q = ReducerQuery::new(&passed.value, Some(ctx));
        let mut state = QueryState::for_query(&q);
        passed.passes.iter().map(|code| self.handed(bag, &q, &mut state, site, passed, code.as_ref()?, holds)).collect()
    }

    /// Whether the argument at `site` hands a callable to the callee its
    /// contract names: `holds` takes the value, a member call's
    /// receiver is an instance of the contract's class, and the argument
    /// sits in the slot once each call before it is counted at what it
    /// gives.
    fn passes_to(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        site: &Witness,
        passed: &super::types::PassedIn,
        holds: &dyn Fn(&InferredType) -> bool,
    ) -> bool {
        use crate::model::file_analysis::ListValues;
        let at = site.span.start;
        let value = self.operand(bag, q, state, at, &passed.value);
        let arms: Vec<&InferredType> = match &value {
            None => return false,
            Some(Operand::Known(value)) => value.receiver_arms().iter().collect(),
            // As one nothing types: only what it is known to be counts.
            Some(Operand::Waits(value)) => value.known_arms().collect(),
        };
        // An argument that may hold the callable hands it the contract's
        // values whenever it does (`$cb` past a call that may have written
        // it is the callable or anything).
        if !arms.iter().any(|arm| holds(arm)) {
            return false;
        }
        if let Some((receiver, class)) = &passed.receiver {
            let order = class_order(q);
            let is_one = |t: &InferredType| t.class_names().any(|c| order.ancestry(c).isa(class));
            let of_the_class = match self.operand(bag, q, state, at, receiver) {
                None => false,
                Some(Operand::Known(object)) => is_one(&object),
                Some(Operand::Waits(object)) => object.known_arms().any(is_one),
            };
            if !of_the_class {
                return false;
            }
        }
        if passed.slot.reads_counted_calls(&passed.place) {
            let place = passed.place.as_read(|span| {
                match self.operand(bag, q, state, at, &WitnessAttachment::Expr(span)) {
                    None => ListValues::Exactly(1),
                    Some(Operand::Known(t)) => t.list_values(),
                    Some(Operand::Waits(t)) => t.term().list_values(),
                }
            });
            return passed.slot.admits(&place);
        }
        true
    }

    /// `sole_witness`: is this attachment's value a pass-through of ONE
    /// sub-chase, or a fold over several? With siblings present, whatever a
    /// sub-chase answers is combined with them before this frame returns. Counted over every
    /// witness reaching the point, including any `raw` leaves out.
    fn materialize_raw(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        raw: Vec<&Witness>,
        sole_witness: bool,
    ) -> Vec<Witness> {
        crate::util::ghost_stats::count_by("materialize.witnesses_read", raw.len() as u64);
        #[cfg(test)]
        MATERIALIZE_READS.with(|c| c.set(c.get() + raw.len() as u64));
        // A gated witness holds only where control comes back from each of
        // its gates: dropped where one does not, else read as its arm. An
        // effect arm a gate closes ends the way that gate's call does: the
        // callable was looked at, so never no evidence; a path its join
        // speaks for nothing on, reached, silences the join.
        // A `Where` witness reads its `then` arm where its question holds
        // as the reader's context decides it, else its `otherwise` arm.
        // A `TagGuard` holds only where its tag reads as the one its site
        // computed.
        // A `Receives` witness is what the calls passing its callable pass
        // to the parameter, and no witness where none does.
        let gated = raw.iter().any(|w| {
            matches!(
                w.payload,
                WitnessPayload::Gated { .. }
                    | WitnessPayload::Where { .. }
                    | WitnessPayload::TagGuard(_)
                    | WitnessPayload::Receives { .. }
                    | WitnessPayload::Parameter(_)
                    | WitnessPayload::Demanded(_)
                    | WitnessPayload::Tested(_)
                    | WitnessPayload::ScalarOf { .. }
                    | WitnessPayload::KeyedArm { .. }
                    | WitnessPayload::ArgWritten { .. }
                    | WitnessPayload::Starts { .. }
            )
        });
        let mut opened: Vec<Option<Witness>> = Vec::with_capacity(if gated { raw.len() } else { 0 });
        let mut dropped = vec![false; if gated { raw.len() } else { 0 }];
        let mut failed_a_test = false;
        // The calls each witness holds under, where this file does not say
        // how they end and the run holds what it does not say, and the tests
        // of a value still being solved.
        let mut under: Vec<StandsUnder> = vec![StandsUnder::default(); if gated { raw.len() } else { 0 }];
        for (i, w) in raw.iter().enumerate().take_while(|_| gated) {
            // What a test of a value guards is opened as any other payload is,
            // where the test lets it run.
            let tested = match &w.payload {
                WitnessPayload::Tested(c) => Some(c),
                _ => None,
            };
            let runs = q.identity() || tested.is_none_or(|c| {
                // Every test is asked, also past one that fails: a loop's next
                // round may ask what this one did not, and starts over for it.
                c.tests.iter().fold(true, |runs, (value, holds)| {
                    let test = if let WitnessAttachment::Expr(at) = value { at.start } else { w.span.start };
                    let value_q = q.derive(value).at(Some(ReadPoint::position(test))).uncounted();
                    // An unknown call counts as the one value it is written as.
                    let value_q = match holds {
                        super::Holds::Length(_) => value_q.counted_as_written().unwrap_or(value_q),
                        super::Holds::Text(_) | super::Holds::Object(_) | super::Holds::Untyped | super::Holds::Kind(_) => value_q,
                    };
                    // A value nothing types may be any a test asks for.
                    match self.query_rec(bag, &value_q, state).operand() {
                        Some(Operand::Waits(value)) => {
                            under[i].tests.push((value.term().clone(), holds.clone()));
                            runs
                        }
                        Some(Operand::Known(value)) => runs && holds.may_hold(&value),
                        None => runs,
                    }
                })
            });
            if !runs {
                dropped[i] = true;
                failed_a_test = true;
                opened.push(None);
                continue;
            }
            let payload = match tested.map_or(&w.payload, |c| &c.arm) {
                WitnessPayload::Gated { gates, arm } => match (self.closed_gate(bag, q, state, gates), arm) {
                    (None, Some(a)) => {
                        under[i].calls = waits_of(bag, q, gates, EndsAsk::Ends);
                        Some((**a).clone())
                    }
                    // Where the calls may yet not come back, what the other
                    // arms hold is held beside the value coming in, by the
                    // place the region is of (`region_or_standing`).
                    (None, None) if waits_of(bag, q, gates, EndsAsk::Ends).is_empty() => return Vec::new(),
                    (None, None) => None,
                    (Some(ends), Some(a)) if matches!(**a, WitnessPayload::Effect(_)) => Some(WitnessPayload::Effect(super::types::Effect::Ends(ends))),
                    (Some(_), _) => None,
                },
                WitnessPayload::ArgWritten { call, arm } => {
                    let ends = self.expr_ends(bag, q, state, call, EndsAsk::ArgWrites);
                    under[i].calls = waits_of(bag, q, std::slice::from_ref(call), EndsAsk::ArgWrites);
                    ends.is_none_or(|e| e.contains(super::types::Ends::WRITES_ARGS)).then(|| (**arm).clone())
                }
                WitnessPayload::Where { question, then, otherwise } => {
                    use crate::model::file_analysis::Verdict;
                    let verdict = match q.context {
                        Some(ctx) => question.decide(ctx),
                        None => question.undecided(),
                    };
                    match verdict {
                        Verdict::Yes => Some((**then).clone()),
                        Verdict::No => otherwise.as_deref().cloned(),
                    }
                }
                WitnessPayload::Demanded(d) => open_demanded(d, q),
                WitnessPayload::Starts { from, called: false } => Some(WitnessPayload::Edge(from.clone())),
                WitnessPayload::Starts { from, called: true } => Some(WitnessPayload::Edge(Called::stated(bag, q.context, from.clone()).into_attachment())),
                WitnessPayload::ScalarOf { of, reads } => read_as_one_value(&WitnessPayload::Edge(of.clone()), *reads),
                // An arm on which the key is surely undef never reaches the
                // region its guard decides.
                WitnessPayload::KeyedArm { key, arm } => {
                    let key_q = q.derive(key).at(Some(ReadPoint::position(w.span.start))).uncounted();
                    let undef = match self.query_rec(bag, &key_q, state).operand() {
                        Some(Operand::Known(t)) => matches!(t, InferredType::Undef | InferredType::Never),
                        Some(Operand::Waits(_)) | None => false,
                    };
                    crate::util::ghost_stats::count(if undef { "partition.arm.dropped" } else { "partition.arm.kept" });
                    (!undef).then(|| (**arm).clone())
                }
                WitnessPayload::TagGuard(g) => {
                    let tag_q = q.derive(&g.tag).uncounted().for_part(Part::Written);
                    let read = match self.query_rec(bag, &tag_q, state).operand() {
                        Some(Operand::Known(t)) => matches!(t, InferredType::RefTagOf { site, .. } if bag.here(site) == Some(g.site)),
                        // The guard proves nothing yet: the value stays as wide.
                        Some(Operand::Waits(_)) | None => false,
                    };
                    read.then(|| g.proves.clone())
                }
                WitnessPayload::Parameter(p) if q.arg_shape().binds(bag, p.callable) => {
                    use super::reducers::Given;
                    let given = q.given(&p.takes);
                    // Whether the call passes every value it could decides
                    // all but one value found where the parameter takes it.
                    if !matches!((&given, &p.takes), (Given::Value(_), super::Takes::One { .. })) {
                        q.arity_hint();
                    }
                    match given {
                        Given::Value(InferredType::Unknown) | Given::Untold => p.handed.as_deref().cloned(),
                        Given::Value(t) => Some(WitnessPayload::InferredType(BagType::of(t))),
                        Given::Nothing => p.default.clone().map(WitnessPayload::Edge),
                    }
                }
                WitnessPayload::Parameter(p) => p.handed.as_deref().cloned(),
                // The contract's plugin states the type, so the opened
                // witness carries its source, not the parameter's.
                WitnessPayload::Receives { callable, index } => {
                    let received = self.received(bag, q, state, *callable, *index);
                    dropped[i] = received.is_none();
                    opened.push(received.map(|(ty, source)| Witness {
                        attachment: w.attachment.clone(),
                        source,
                        payload: WitnessPayload::InferredType(BagType::of(ty)),
                        span: w.span,
                    }));
                    continue;
                }
                stands => {
                    opened.push(tested.map(|_| Witness { payload: stands.clone(), ..(*w).clone() }));
                    continue;
                }
            };
            dropped[i] = payload.is_none();
            opened.push(payload.map(|payload| Witness { attachment: w.attachment.clone(), source: w.source.clone(), payload, span: w.span }));
        }
        // A call's out-write whose callee writes nothing leaves the join it
        // stood in with the value from before the call alone, the whole of
        // it, as if the call were never a write.
        let sole_witness = sole_witness
            || matches!(q.attachment, WitnessAttachment::Join { .. })
                && raw.len() == 2
                && raw.iter().zip(&dropped).any(|(w, d)| *d && matches!(w.payload, WitnessPayload::ArgWritten { .. }));
        let first = raw.first().copied();
        // Most attachments hold no gated witness; they skip the rebuild.
        let under: Vec<StandsUnder> = under.into_iter().zip(&dropped).filter(|(_, d)| !**d).map(|(w, _)| w).collect();
        let raw: Vec<&Witness> = if gated {
            raw.iter().enumerate().filter(|(i, _)| !dropped[*i]).map(|(i, w)| opened[i].as_ref().unwrap_or(w)).collect()
        } else {
            raw
        };
        // No path a construct names comes out of it: whoever names it takes
        // none of them, which is not the same as one that brings nothing. So
        // is a join whose tests let no path through: nothing gets past it.
        let names_ways = |att: &WitnessAttachment| matches!(att, WitnessAttachment::Join { role, .. } if role.names_ways() || failed_a_test);
        let nowhere = |w: &Witness| Witness { payload: WitnessPayload::InferredType(BagType::of(InferredType::Never)), ..w.clone() };
        if let (true, Some(w)) = (gated && raw.is_empty() && (names_ways(q.attachment) || matches!(q.attachment, WitnessAttachment::ReturnArmsUnder { .. } | WitnessAttachment::Outcome { .. })), first) {
            return vec![nowhere(w)];
        }
        let window = super::reducers::LiveWindow::at(&raw, q);
        // A variable read recorded at `Expr(span)` asks at its own site,
        // less the statement the builder says it is evaluated before.
        let read = match q.attachment {
            WitnessAttachment::Expr(span) => Some(ReadPoint {
                at: raw
                    .iter()
                    .find_map(|w| match w.payload {
                        WitnessPayload::EvaluatedAfter(s) => Some(s.end),
                        _ => None,
                    })
                    .unwrap_or(span.start),
                skips: raw.iter().find_map(|w| match w.payload {
                    WitnessPayload::EvaluatedBefore(s) => Some(s),
                    _ => None,
                }),
            }),
            _ => None,
        };
        let mut out: Vec<Witness> = Vec::with_capacity(raw.len());
        // Where joins that answer nothing land: nothing comes out of the
        // construct with a value, which is no write of one nothing types.
        let mut silent: Vec<Point> = Vec::new();
        let mut recurring: Vec<Recurring> = Vec::new();
        let mut stood = 0;
        for (i, &w) in raw.iter().enumerate() {
            hold_since(q, &mut out, &mut stood, i.checked_sub(1).and_then(|i| under.get(i)), i);
            if window.is_dead(&raw, w) {
                continue;
            }
            let on = under.get(i).cloned().unwrap_or_default();
            match &w.payload {
                // An edge into the effect lane carries how its target ends,
                // never a type (the `Member{.., Effects}` mirror).
                WitnessPayload::Edge(target) if target.asks_effects() => {
                    let sub_q = q.derive(target);
                    let ends = self.query_rec(bag, &sub_q, state).ends();
                    if let Some(e) = ends {
                        out.push(Witness {
                            attachment: w.attachment.clone(),
                            source: w.source.clone(),
                            payload: WitnessPayload::Effect(super::types::Effect::Ends(e)),
                            span: w.span,
                        });
                    }
                }
                WitnessPayload::Edge(target) => {
                    // An arm of a join is chased with the cut mark cleared, so
                    // the mark it comes back with is its own.
                    let joined = matches!(q.attachment, WitnessAttachment::Join { .. });
                    let counted = q.attachment.counts_untyped_arms() && !q.attachment.is_temporal();
                    let outer_low =
                        (joined || counted).then(|| std::mem::replace(&mut state.low_cut, Taint::CLEAN));
                    let resolved = self.chase_edge(bag, q, w, target, read, sole_witness, state);
                    let resolved = match (resolved, target) {
                        (Some(t), WitnessAttachment::Join { .. }) => Some(self.region_or_standing(bag, q, state, w, target, t)),
                        (t, _) => t,
                    };
                    // An arm of a counted fold (a return arm, a member write)
                    // that comes back with no type is an untyped arm, whatever
                    // its chase cut: a cycle through the fold itself answers
                    // the frame's name (`return __SUB__->($n - 1)`), never
                    // nothing, and the solve closes it.
                    if let (false, Some(outer_low)) = (joined, outer_low) {
                        state.low_cut = outer_low.min(state.low_cut);
                    }
                    if let (true, Some(outer_low)) = (joined, outer_low) {
                        let cut = state.low_cut;
                        state.low_cut = outer_low.min(cut);
                        // An arm whose chase closed at this join and came back
                        // untyped is a recurrence through the join (`$n =
                        // $n->parent` in a loop): it is an arm of the head's
                        // equation, solved below once every other arm is known.
                        // Closed at a frame above the join, an untyped arm is
                        // untyped, and stands as what nothing names. One that
                        // came back typed (`$s = $s . 'x'`) says what it adds.
                        let untyped = matches!(resolved, None | Some(InferredType::Unknown));
                        let join = state.open_joins.last().copied().filter(|_| cut != Taint::TRUNCATED);
                        // One that came back as the join's own pass and nothing
                        // else read the join and found nothing standing yet (a
                        // path round the loop that writes nothing, or a write
                        // that grows what the join holds): it is one too,
                        // wherever its cut was last remembered to close.
                        let own = state.open_joins.last().and_then(|j| state.frame_names.get(j)).is_some_and(|&name| {
                            resolved.as_ref().is_some_and(|t| t.is_pending() && t.without_pass(name).is_none())
                        });
                        if own {
                            recurring.push(Recurring { w, cut, value: resolved, on });
                            continue;
                        }
                        if untyped && join == Some(cut) {
                            recurring.push(Recurring { w, cut, value: resolved, on });
                            continue;
                        }
                    }
                    match resolved {
                        Some(t) if t.is_never() && names_ways(target) && !names_ways(q.attachment) => {}
                        // Ways out one of which speaks for nothing silence
                        // whoever takes them, as an arm of its own would. One
                        // that only brings a value nothing types answers it.
                        None if joined && names_ways(target) => return Vec::new(),
                        Some(t) => out.push(Witness {
                            attachment: w.attachment.clone(),
                            source: w.source.clone(),
                            payload: WitnessPayload::InferredType(BagType::of(t)),
                            span: w.span,
                        }),
                        // An arm of a value that every arm makes up is
                        // still a way in: untyped, it makes the whole
                        // untyped, rather than leaving the others to speak
                        // for it. A lone arm is the whole: what it lacks,
                        // the value lacks. A join says so of its place even
                        // then: only one no path comes out of says nothing.
                        None if q.attachment.folds_every_arm() && (!sole_witness || joined) => out.push(Witness {
                            attachment: w.attachment.clone(),
                            source: w.source.clone(),
                            payload: WitnessPayload::InferredType(BagType::of(InferredType::Unknown)),
                            span: w.span,
                        }),
                        None if target.folds_every_arm() => silent.push(w.span.start),
                        None if q.attachment.counts_untyped_arms() => out.push(Witness {
                            attachment: w.attachment.clone(),
                            source: w.source.clone(),
                            payload: WitnessPayload::Fact {
                                family: super::tags::FACT_UNTYPED_ARM.into(),
                                key: String::new(),
                                value: super::types::FactValue::Bool(true),
                            },
                            span: w.span,
                        }),
                        // An edge that didn't resolve drops out — same as a
                        // witness no reducer claims. The write it lowered
                        // still HAPPENED: its `Reset` marker records that.
                        None => {}
                    }
                }
                WitnessPayload::Blessed { held, class } => {
                    if let Some(t) = self.blessed(bag, q, state, w, held, class) {
                        out.push(Witness { payload: WitnessPayload::InferredType(BagType::of(t)), ..w.clone() });
                    }
                }
                WitnessPayload::Kept(slot) => {
                    let held = self.held_by_the_object(bag, q, state, slot).or_else(|| self.query_rec(bag, &q.derive(slot).at(None).uncounted(), state).handed_on());
                    out.extend(held.map(|t| Witness { payload: WitnessPayload::InferredType(BagType::of(t)), ..w.clone() }));
                }
                WitnessPayload::Constructs(_) => {
                    out.extend(self.constructed(bag, q, state).map(|t| Witness { payload: WitnessPayload::InferredType(BagType::of(t)), ..w.clone() }));
                }
                WitnessPayload::Projected { base, step } => {
                    // Materialize the base, then narrow through the step,
                    // with the index in hand so imported structural types
                    // project too.
                    // A Variable base resolves its binding like the Edge arm
                    // above (`$h{k}` projects off `%h`, whose witnesses live
                    // on the decl scope, not the access scope).
                    // The base is drilled into: its parts are read.
                    let whole = q.whole();
                    let as_written = *q.part() == Part::Written && matches!(step, ProjectionStep::Compared(_));
                    // The base is asked for the part drilled into alone where
                    // it is a place's value, whose writes to other parts are
                    // then no steps of this read.
                    let whole = match super::reducers::Part::key(step) {
                        Some(key) if drills_a_place(bag, base) => whole.for_part(q.part().below(key)),
                        _ if as_written => whole.for_part(Part::Written),
                        _ => whole,
                    };
                    let base_t = match (base, q.context) {
                        (WitnessAttachment::Variable { name, scope }, Some(ctx)) => {
                            // The read's own point, as the Edge arm above.
                            let point = read.unwrap_or_else(|| ReadPoint::position(scope_point(ctx.scopes, *scope)));
                            self.query_variable_with_visited(
                                bag, ctx, name, *scope, point,
                                Some(&whole), state,
                            )
                        }
                        (WitnessAttachment::Place(place), Some(ctx)) if place.is_variable() => {
                            let point = read.or_else(|| binding_scope_end(ctx, &place.root).map(ReadPoint::position));
                            self.query_variable_place(bag, ctx, place, point, Some(&whole), state)
                        }
                        _ => {
                            let sub_q = q.derive(base)
                                .uncounted().for_part(whole.part().clone());
                            self.query_rec(bag, &sub_q, state).handed_on()
                        }
                    };
                    // A use stands past itself whatever its read answers:
                    // a value nothing types is still one the use took.
                    let base_t = match self.bound_stood_in(bag, q, state, w.span.start, base_t.clone()) {
                        // A kind test the assumption passes leaves it as it
                        // was (`reftype $o eq 'HASH'` takes a blessed hash);
                        // one that refuses it tested a value nothing typed, as
                        // does a text test, which says what that was. What
                        // stands in for a part has no bound beneath the test
                        // to speak where the test says nothing.
                        None if matches!(step, ProjectionStep::Admits(_) | ProjectionStep::Compared(_)) || is_of_part(q.attachment) => {
                            let passed = base_t.and_then(|t| self.read_step(bag, q, state, t.clone(), step).filter(|p| !p.is_never()).map(|_| t));
                            Some(passed.unwrap_or(InferredType::Unknown))
                        }
                        base_t => match step {
                            // What nothing types is as many values as its syntax can give.
                            ProjectionStep::Values { gives } => match base_t {
                                Some(t) if t.is_known() => Some(t),
                                None if gives.is_one() => None,
                                _ => Some(InferredType::listed(vec![(InferredType::Unknown, *gives)], crate::model::file_analysis::ListForm::Values, class_order(q))),
                            },
                            _ => base_t,
                        },
                    };
                    let tested_known = base_t.as_ref().is_some_and(|t| t.is_known());
                    let answered = base_t.and_then(|base_raw| match as_written {
                        true => Some(base_raw),
                        false => self.read_step(bag, q, state, base_raw, step),
                    });
                    // An arm of a join is a way in, as an edge arm is: one
                    // nothing types makes the place untyped rather than
                    // leaving the other arms to speak for it.
                    let answered = answered.or_else(|| (q.attachment.folds_every_arm() && (!sole_witness || matches!(q.attachment, WitnessAttachment::Join { .. }))).then_some(InferredType::Unknown));
                    // A guard proves something of the value standing under it.
                    // Where it tested one nothing typed it says nothing, and
                    // what stands there may be typed since: `$c && $c->{p}`
                    // tests `$c` before `->{p}` uses it as a hash. One that took
                    // away all that was known of its value says so: past
                    // `ref $x`, an `$x` that is a hash or unknown is unknown.
                    let proof = |p: &&Witness| p.span == w.span && matches!(p.payload, WitnessPayload::Proof(_));
                    let answered = answered.filter(|t| t.is_known() || tested_known || w.span.start == w.span.end || !raw.iter().any(|p| proof(&p)));
                    if let Some(t) = answered {
                        out.push(Witness {
                            attachment: w.attachment.clone(),
                            source: w.source.clone(),
                            payload: WitnessPayload::InferredType(BagType::of(t)),
                            span: w.span,
                        });
                    }
                }
                WitnessPayload::Tuple(elems) => {
                    // Every slot must answer: a partial tuple would put the
                    // wrong type at an index. Opaque frames throughout — the
                    // value is assembled here, no sub-chase names it.
                    let mut types = Vec::with_capacity(elems.len());
                    for el in elems {
                        let sub_q = q.derive(&el.value)
                            .uncounted();
                        let t = {
                            self.query_rec(bag, &sub_q, state).handed_on()
                        };
                        // A slot nothing types is an unknown slot; its
                        // neighbours keep their types.
                        types.push((t.unwrap_or(InferredType::Unknown), el.gives));
                    }
                    if !types.is_empty() {
                        let list = InferredType::listed(types, crate::model::file_analysis::ListForm::Values, class_order(q));
                        out.push(Witness {
                            attachment: w.attachment.clone(),
                            source: w.source.clone(),
                            payload: WitnessPayload::InferredType(BagType::of(list)),
                            span: w.span,
                        });
                    }
                }
                WitnessPayload::Composite(c) => {
                    // Opaque: the value is assembled here from its parts'
                    // values, never one of them.
                    // What a container is does not depend on what it
                    // holds: asked for that alone, its elements go unread.
                    let holds = !q.identity();
                    // An operand that never completes leaves the value unbuilt.
                    let unbuilt = std::cell::Cell::new(false);
                    let unblessed = *q.part() == Part::Unblessed;
                    let refers = matches!(&**c, super::Composite::Reference { .. });
                    let mut part_past = |att: &WitnessAttachment, past: u32| {
                        let mut sub_q = q.derive(att).uncounted();
                        if unblessed && refers {
                            sub_q = sub_q.for_part(Part::Unblessed);
                        }
                        let t = self.query_rec(bag, &sub_q, state).operand()?;
                        unbuilt.set(unbuilt.get() || matches!(&t, Operand::Known(t) if t.is_never()));
                        match past {
                            0 => Some(t),
                            _ => self.read_step(bag, q, state, t.handed_on(), &ProjectionStep::Tail(past)).map(Operand::of),
                        }
                    };
                    let mut part = |att: &WitnessAttachment| part_past(att, 0);
                    let given = |t: Option<Operand>| t.map(Operand::handed_on);
                    let value = match &**c {
                        made if unblessed && made.makes_reference().is_some() => {
                            made.makes_reference().map(|fresh| InferredType::empty_container(fresh == super::Fresh::Hash, crate::model::file_analysis::ListForm::Ref))
                        }
                        super::Composite::Claimed { says, of } => {
                            let held = of.as_ref().and_then(|of| given(part(of))).filter(|t| t.is_known());
                            let says = self.bound_type(bag, q, state, says).filter(|t| t.is_known());
                            match (says, held) {
                                (Some(says), Some(held)) => Some(crate::model::file_analysis::claimed(&says, &held, class_order(q))),
                                (says, held) => says.or(held),
                            }
                        }
                        super::Composite::Hash { parts, form } => {
                            use crate::model::file_analysis::{Held, SharedKeys, WriteKey};
                            let order = class_order(q);
                            let literal = |keys: Vec<(String, Option<Held>)>| InferredType::HashWithKeys { keys: SharedKeys::in_order(keys), rest: None, form: *form };
                            // Named keys in a row are one literal; what a
                            // spread merges, and the names after it, are laid
                            // over it by the one merge.
                            let mut merged: Option<InferredType> = None;
                            let mut keys: Vec<(String, Option<Held>)> = Vec::new();
                            // A key written later replaces one written before
                            // (the shape sorts its keys, so where it stood is
                            // no part of it). Found by name, not by a scan: a
                            // literal of N keys is N steps, not N².
                            let mut at: super::QueryMap<String, usize> = super::QueryMap::default();
                            let mut laid: Vec<InferredType> = Vec::new();
                            for p in parts {
                                let spread = match p {
                                    super::HashPart::Key(k, v) => {
                                        let v = holds.then(|| given(part_past(v, 0))).flatten().map(|t| Held::new(t.stored()));
                                        match at.get(k) {
                                            Some(&i) => keys[i].1 = v,
                                            None => {
                                                at.insert(k.clone(), keys.len());
                                                keys.push((k.clone(), v));
                                            }
                                        }
                                        continue;
                                    }
                                    // A key nothing names is any key.
                                    super::HashPart::Open => InferredType::HashRef,
                                    // An identity read leaves a spread unread: its keys are values.
                                    super::HashPart::Spread { .. } if !holds => InferredType::HashRef,
                                    super::HashPart::Spread { of, past } => given(part_past(of, *past)).unwrap_or(InferredType::HashRef),
                                };
                                if !keys.is_empty() || laid.is_empty() {
                                    at.clear();
                                    laid.push(literal(std::mem::take(&mut keys)));
                                }
                                laid.push(spread);
                            }
                            if !keys.is_empty() || laid.is_empty() {
                                laid.push(literal(keys));
                            }
                            for l in laid {
                                match merged.as_mut() {
                                    None => merged = Some(l),
                                    Some(shape) => {
                                        super::mutation_extension::extend_in_place_typing(shape, &[WriteKey::Merge], Some(&l), Lands::default(), order, Some(&mut |l| self.force_lazy(bag, q.context, state, l)));
                                    }
                                }
                            }
                            merged
                        }
                        // A slot nothing types is an unknown slot; its
                        // neighbours keep their types.
                        // An array or a call among the elements gives its
                        // values (`[1, @rest]`).
                        super::Composite::Array(elems) => Some(InferredType::listed(
                            elems
                                .iter()
                                .map(|e| (holds.then(|| given(part(&e.value))).flatten().unwrap_or(InferredType::Unknown), e.gives))
                                .collect(),
                            crate::model::file_analysis::ListForm::Ref,
                            class_order(q),
                        )),
                        super::Composite::Concat(parts) => {
                            // How many values a part still waited for gives
                            // is not known, so it is any number of them.
                            // TODO(waited-concat): no term splices one. Rule:
                            // the list holds the part's own values, in its
                            // place, once its system is solved.
                            let held = |t: Option<Operand>| match t {
                                Some(Operand::Known(t)) => t,
                                Some(Operand::Waits(_)) | None => InferredType::Unknown,
                            };
                            Some(InferredType::listed(
                                parts.iter().map(|e| (held(part(e)).concatenated(class_order(q)), crate::model::file_analysis::EntryGives::List)).collect(),
                                crate::model::file_analysis::ListForm::Ref,
                                class_order(q),
                            ))
                        }
                        super::Composite::Bitwise { op, left, right } => {
                            // Perl's `|` works on numbers where either side is
                            // one, and on the characters of two strings
                            // elsewhere (`use feature 'bitwise'` aside, which
                            // makes it a number always).
                            // A number by all that is known of it counts as
                            // one: what it may be besides opens the answer.
                            let is_number = |t: &Option<Operand>| {
                                let Some(Operand::Known(t)) = t else { return false };
                                let known = if let InferredType::Open(known, _) = t { known } else { t };
                                matches!(known, InferredType::Numeric | InferredType::Bool)
                            };
                            let sides = [part(left), part(right)];
                            let plain = match sides.iter().any(is_number) {
                                true => InferredType::Numeric,
                                false => crate::model::file_analysis::join(&InferredType::Numeric, &InferredType::String, class_order(q)),
                            };
                            Some(self.operated(bag, q, state, w.span.start, op, sides.map(|side| Some(given(side))), plain))
                        }
                        super::Composite::Operator { op, left, right, plain } => {
                            let sides = [left, right].map(|side| side.as_ref().map(|att| given(part(att))));
                            Some(self.operated(bag, q, state, w.span.start, op, sides, plain.handed_on().clone())).filter(|t| !matches!(t, InferredType::Unknown))
                        }
                        super::Composite::Reference { of, hash } => {
                            // A container the solver still holds by name is
                            // referenced by a term it applies once solved;
                            // read now, the frame had no equation for it.
                            use super::solver::engine as eng;
                            Some(match part(of) {
                                // One name among its arms leaves the whole
                                // container unread: what the open arm or a
                                // sibling holds is joined with it there.
                                Some(Operand::Waits(t)) if t.is_solved_here() => eng::mint_aux(t.term().clone(), eng::AuxOp::Reference { hash: *hash }),
                                Some(Operand::Waits(t)) => reference_to(t.term(), *hash, class_order(q)),
                                Some(Operand::Known(t)) => reference_to(&t, *hash, class_order(q)),
                                None => InferredType::bare_reference(*hash),
                            })
                        }
                        super::Composite::Each { key, value, form } => {
                            use crate::model::file_analysis::{Held, KeyRest, Seq, SharedKeys};
                            let value = Held::new(given(part(value)).unwrap_or(InferredType::Unknown));
                            Some(match key {
                                Some(key) => InferredType::HashWithKeys {
                                    keys: SharedKeys::new(Vec::new()),
                                    rest: Some(KeyRest { key: Held::new(given(part(key)).unwrap_or(InferredType::Unknown)), value }),
                                    form: *form,
                                },
                                None => Seq::new(Vec::new(), vec![value], *form).into_value(),
                            })
                        }
                        super::Composite::Lookup { of, key, by } => {
                            let pair = given(part(of)).map(|held| held.at_key(|| given(part(key))));
                            pair.and_then(|pair| self.read_step(bag, q, state, pair, &ProjectionStep::Lookup(*by)))
                        }
                        super::Composite::Transform { source, op, pass } => {
                            let mut entry = |e: &super::ListEntry| given(part(&e.value)).unwrap_or(InferredType::Unknown);
                            let given = entry(source);
                            let passed = pass.as_ref().map(|p| (entry(p), p.gives));
                            // Over a value the solver holds by name, the list
                            // it makes is a term solved with it.
                            let base = super::solver::engine::list_term((given, source.gives), *op, passed);
                            let is_held = base.passes_named().into_iter().any(super::solver::engine::solves);
                            Some(match is_held {
                                true => super::solver::engine::mint_aux(base, super::solver::engine::AuxOp::Project(ProjectionStep::List(*op))),
                                false => list_made(&base, *op, class_order(q)),
                            })
                        }
                    };
                    // Every operand of a literal, a join of strings, a
                    // bitwise operator or a reference is evaluated to build
                    // it; a callback's value or a list op's pass is not.
                    let strict = matches!(
                        &**c,
                        super::Composite::Hash { .. } | super::Composite::Array(_) | super::Composite::Concat(_)
                            | super::Composite::Bitwise { .. } | super::Composite::Operator { .. } | super::Composite::Reference { .. } | super::Composite::Lookup { .. } | super::Composite::Claimed { .. }
                    );
                    let value = match strict && unbuilt.get() {
                        true => Some(InferredType::Never),
                        false => value,
                    };
                    if let Some(t) = value {
                        out.push(Witness {
                            attachment: w.attachment.clone(),
                            source: w.source.clone(),
                            payload: WitnessPayload::InferredType(BagType::of(t)),
                            span: w.span,
                        });
                    }
                }
                WitnessPayload::ReturnExpr(ReturnExpr::Passed { .. }) => {
                    // What the array holds as the callable is entered: a
                    // write past it replaces it, as one does any value.
                    if raw.iter().any(|o| o.span.start > w.span.start && stands_as_value(o)) {
                        continue;
                    }
                    let stated = raw.iter().find_map(|o| match &o.payload {
                        WitnessPayload::OverInvocant(t) => match t.read() {
                            Said::Known(InferredType::Sequence(s)) => Some(s.prefix()),
                            Said::Known(_) | Said::Waits(_) => None,
                        },
                        _ => None,
                    });
                    out.push(Witness {
                        attachment: w.attachment.clone(),
                        source: w.source.clone(),
                        payload: WitnessPayload::ReturnExpr(passed_window(bag, q, &w.attachment, stated.unwrap_or_default())),
                        span: w.span,
                    });
                }
                WitnessPayload::ReturnExpr(re) if re.reads_attachments() => {
                    // A `Called` reads only under the call that entered the
                    // callable around it; outside one it stays, answering nothing.
                    let re = match re {
                        ReturnExpr::Called(inner) if self.call_binds_site(bag, q, w.span.start) => &**inner,
                        ReturnExpr::Called(_) => {
                            out.push(w.clone());
                            continue;
                        }
                        re => re,
                    };
                    // Opaque: each leaf is read under this query's receiver and
                    // args, and the answer is the expression around it.
                    let resolved = re.map_of(&mut |att, read| match read {
                        LeafRead::OfTheObject => self.held_by_the_object(bag, q, state, att),
                        LeafRead::Whole => self.query_rec(bag, &q.derive(att), state).handed_on(),
                    });
                    let resolved = self.seen(bag, q, state, &resolved).into_owned();
                    out.push(Witness {
                        attachment: w.attachment.clone(),
                        source: w.source.clone(),
                        payload: WitnessPayload::ReturnExpr(resolved),
                        span: w.span,
                    });
                }
                WitnessPayload::Invoke { callee, receiver, args, demand } => {
                    if let Some(t) = self.invoke(bag, q, state, w.span.start, callee, receiver.as_ref(), args.as_deref(), *demand) {
                        out.push(Witness {
                            attachment: w.attachment.clone(),
                            source: w.source.clone(),
                            payload: WitnessPayload::InferredType(BagType::of(t)),
                            span: w.span,
                        });
                    }
                }
                WitnessPayload::Code(c) => match self.plugin_code(bag, q, state, c) {
                    ReducedValue::Type(t) => out.push(Witness {
                        attachment: w.attachment.clone(),
                        source: w.source.clone(),
                        payload: WitnessPayload::InferredType(BagType::of(t)),
                        span: w.span,
                    }),
                    ReducedValue::Effects(_) | ReducedValue::None => {}
                },
                WitnessPayload::FreeValue { table, name, fallback } => {
                    let ask = FreeAsk::Holds(*table);
                    if let Some(t) = self.free_name(bag, q, state, FreeName { name, fallback: fallback.as_deref(), written_in: None }, &ask, ArgCount::NoCall, super::reducers::Handed::NONE, None, &super::reducers::PassedArgs::default()) {
                        out.push(Witness {
                            attachment: w.attachment.clone(),
                            source: w.source.clone(),
                            payload: WitnessPayload::InferredType(BagType::of(t)),
                            span: w.span,
                        });
                    }
                }
                // Only where the tag is minted: a copy keeps the names it was
                // given there.
                WitnessPayload::InferredType(t)
                    if let Said::Known(InferredType::RefTagOf { of: Some(of), names: None, subject, site, via }) = t.read()
                        && bag.here(*site).map(WitnessAttachment::Expr).as_ref() == Some(&w.attachment) =>
                {
                    // The class a `ref`/`blessed` string spells is the class
                    // its operand holds, when it holds exactly one
                    // (`InferredType::ref_tag`, the one rule).
                    let operand = bag.here(*of).map(WitnessAttachment::Expr).and_then(|of| {
                        // The operand reads in the same body, under the same
                        // call: `ref $self` names the class the call was
                        // made on, not the one `$self` is declared in.
                        let of_q = q.derive(&of).at(Some(super::ReadPoint::position(w.span.start))).uncounted();
                        self.query_rec(bag, &of_q, state).handed_on()
                    });
                    use super::solver::engine as eng;
                    let payload = match operand {
                        // An operand the solver holds by name, whole or on an
                        // arm, has no class yet: the string is a term over it,
                        // solved with it.
                        Some(t) if t.holds_solver_name() => {
                            eng::mint_aux(t, eng::AuxOp::Project(ProjectionStep::RefTag { via: *via, site: *site, subject: subject.clone() }))
                        }
                        Some(t) => t.ref_tag(*via, *site, subject.clone(), class_order(q)),
                        // Nothing says the operand yet: it is read where the
                        // string is used.
                        None => InferredType::RefTagOf { subject: subject.clone(), site: *site, via: *via, of: Some(*of), names: None },
                    };
                    out.push(Witness {
                        attachment: w.attachment.clone(),
                        source: w.source.clone(),
                        payload: WitnessPayload::InferredType(BagType::of(payload)),
                        span: w.span,
                    });
                }
                // A call that names no object passes one all the same
                // (`f($node)`): what it passes first stands, not the guess.
                WitnessPayload::OverInvocant(_) if passes_first(bag, q) => {}
                WitnessPayload::OverInvocant(t) => {
                    let bound = bind_invocant(t.handed_on().clone(), q.supplied_receiver(), class_order(q));
                    out.push(Witness { payload: WitnessPayload::InferredType(BagType::of(bound)), ..w.clone() })
                }
                _ => out.push(w.clone()),
            }
        }
        hold_since(q, &mut out, &mut stood, raw.len().checked_sub(1).and_then(|i| under.get(i)), raw.len());
        if !recurring.is_empty() {
            crate::util::stack::with_stack_headroom(|| self.close_recurring(bag, q, state, recurring, &mut out));
        }
        if !silent.is_empty() {
            out.retain(|w| !(matches!(w.payload, WitnessPayload::Reset) && silent.contains(&w.span.start)));
        }
        out
    }

    /// What a region's `join` answers, `t`, where an arm of it that comes
    /// back silences it (`closed_gate`) and this file does not say whether
    /// one does: `t`, or the value standing where the region begins.
    fn region_or_standing(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, w: &Witness, join: &WitnessAttachment, t: InferredType) -> InferredType {
        if q.context.is_none_or(|c| c.index.left_open().is_none()) {
            return t;
        }
        let mut on: Vec<Calls> = Vec::new();
        for gates in bag.silencing_gates(join) {
            if self.closed_gate(bag, q, state, gates).is_none() {
                on.push(waits_of(bag, q, gates, EndsAsk::Ends));
            }
        }
        if on.is_empty() {
            return t;
        }
        let at = w.span.start;
        let before = q.derive(q.attachment).at(Some(ReadPoint { at, skips: Some(Span { start: at, end: at }) }));
        let standing = self.query_rec(bag, &before, state).handed_on();
        on.into_iter().fold(t, |t, on| {
            let args = super::reducers::PassedArgs::new(vec![t]);
            held_if(on, args, standing.clone()).unwrap_or(InferredType::Unknown)
        })
    }

    /// The arms of a join that came back as the join itself, or untyped
    /// through it, closed with it (`solve_loop_head`). Each was chased with the
    /// join held by name, so it already says what a pass round the loop adds
    /// (`$n = $n->parent` keeps the class), whatever the join comes to: no arm
    /// is chased again. One that answers nothing (`$p = $p->{up}`) makes the
    /// join untyped, as any untyped arm does.
    fn close_recurring(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        recurring: Vec<Recurring>,
        out: &mut Vec<Witness>,
    ) {
        let join = state.open_joins.last().copied();
        // An answered arm nothing types is an entry too: the top, which
        // the head's equation holds as any other arm (`my (@l) = ()` read
        // untyped, then pushed to round the loop, is `[T…] | …`), alone or
        // beside others: what a pass adds shows beside it either way.
        let answered: Vec<InferredType> = out
            .iter()
            .filter_map(|w| match &w.payload {
                WitnessPayload::InferredType(t) => Some(if t.handed_on().is_known() { t.handed_on().clone() } else { InferredType::Unknown }),
                _ => None,
            })
            .collect();
        // With no arm answered yet the head starts at nothing.
        let seed = crate::model::file_analysis::join_all(&answered, &crate::model::file_analysis::Unordered).unwrap_or_else(least);
        // An arm already answered that holds the head's name (a remembered
        // answer read round the loop) is an arm of the head's equation like
        // the recurring ones: it sits in the seed, and reads what they read.
        let name = join.map(|join| state.frame_name(join));
        let reaches = |t: &InferredType| {
            name.is_some_and(|name| {
                t.passes_named().contains(&name)
                    || super::solver::engine::aux_reached(t).iter().any(|a| super::solver::engine::aux_of(*a).is_some_and(|aux| aux.base.passes_named().contains(&name)))
            })
        };
        let holds_head: Vec<usize> = out
            .iter()
            .enumerate()
            .filter(|(_, w)| matches!(&w.payload, WitnessPayload::InferredType(t) if reaches(t.handed_on())))
            .map(|(i, _)| i)
            .collect();
        // A head inside another loop's joins that loop's system: no depth
        // bound.
        let resolved: Vec<Option<InferredType>> = match join {
            None => {
                for r in &recurring {
                    state.close_cut_at(r.cut);
                }
                state.short = true;
                recurring.iter().map(|_| None).collect()
            }
            // A head the solver cannot take reads the top round the loop.
            Some(join) => {
                self.solve_loop_head(bag, q, state, join, &seed, &recurring).unwrap_or_else(|| recurring.iter().map(|_| None).collect())
            }
        };
        let head = resolved.first().cloned().flatten().unwrap_or(InferredType::Unknown);
        for i in holds_head {
            out[i].payload = WitnessPayload::InferredType(BagType::of(head.clone()));
        }
        for (Recurring { w, .. }, resolved) in recurring.into_iter().zip(resolved) {
            out.push(Witness {
                attachment: w.attachment.clone(),
                source: w.source.clone(),
                payload: WitnessPayload::InferredType(BagType::of(resolved.unwrap_or(InferredType::Unknown))),
                span: w.span,
            });
        }
    }

    /// The loop head `join`: the join of `seed` and its arms that come back
    /// round the loop, each chased with the head held by name, is
    /// the head's equation, which the order-free solver takes whole (no
    /// rounds, no depth bound). Each recurring arm reads the head's least
    /// value, which holds what the arm adds. `None` where the system is no
    /// whole equation (counted): the rounds answer instead.
    #[allow(clippy::too_many_arguments)]
    fn solve_loop_head(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        join: u32,
        seed: &InferredType,
        recurring: &[Recurring],
    ) -> Option<Vec<Option<InferredType>>> {
        let order = super::reducers::class_order(q);
        let name = state.frame_name(join);
        let arms: Vec<Option<InferredType>> = recurring.iter().map(|r| r.on.clone().held(r.value.clone())).collect();
        // An arm that answers nothing is a value nothing names: the top in
        // the head's equation, as the rounds pushed it.
        let ts: Vec<InferredType> = arms.iter().map(|r| r.clone().filter(InferredType::is_known).unwrap_or(InferredType::Unknown)).collect();
        let body = super::reducers::join_arms_at(q.attachment, &[std::slice::from_ref(seed), &ts].concat(), order);
        let Some(body) = body else {
            crate::util::ghost_stats::count("solver.head.fallback.untyped_arm");
            return None;
        };
        let (solved, at) = match state.solve_frame_system(self, bag, name, ReducedValue::Type(body), q, true, frame_name(bag, q)) {
            Ok(ReducedValue::Type(sol)) => (true, Some(sol)),
            Ok(_) => (true, None),
            Err(body) => (
                false,
                match bailed(name, body, class_order(q)) {
                    ReducedValue::Type(t) => Some(t),
                    ReducedValue::Effects(_) | ReducedValue::None => None,
                },
            ),
        };
        // A head whose least value is nothing is reached with no value at
        // all, and says so however it was entered: an arm nothing types is
        // the top above, so none is hidden here.
        let at = match at {
            None if solved => Some(least()),
            at => at,
        };
        crate::util::ghost_stats::count(if solved { "solver.head.solved" } else { "solver.head.fallback" });
        // Every remembered answer that holds the head's name holds its
        // value, which the head now has. A head set aside for an outer
        // system has no value yet: it answers its own name, and the answers
        // holding that name wait for the outer solve (closing the name over
        // itself would read it as the least value, nothing).
        if !super::solver::engine::is_deferred(name) {
            state.close_aux_over(vec![(name, at.clone())], &Closing::of(q));
        }
        Some(recurring.iter().map(|_| at.clone()).collect())
    }

    /// Materialize `att` under `q`'s point and context, in an opaque frame:
    /// an `Invoke` operand is an input to this frame's answer, never the
    /// answer itself. A storage location (`is_temporal`) is read where the
    /// call at `site` reads it, not at the point the outer query asks from.
    fn operand(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        site: Point,
        att: &WitnessAttachment,
    ) -> Option<Operand> {
        let sub_q = {
            // The enclosing call's receiver and arguments still bind inside
            // the operand (`return $self->m` typed at a `Child->outer` site,
            // `return $x->m` with `$x` a parameter): it is read in this frame.
            let sub_q = q.derive(att).uncounted();
            match att.is_temporal() {
                true => sub_q.at(Some(ReadPoint::position(site))),
                false => sub_q,
            }
        };
        self.query_rec(bag, &sub_q, state).operand()
    }

    /// The value of the operator `op` over `sides`, as Perl runs it: the
    /// left operand's overload, else the right's with the two swapped, else
    /// `plain`. An operator of one operand has `None` in place of the other.
    /// An operand nothing types may be an object of any class, and so may
    /// what the operator gives.
    #[allow(clippy::too_many_arguments)]
    fn operated(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        site: Point,
        op: &str,
        sides: [Option<Option<InferredType>>; 2],
        plain: InferredType,
    ) -> InferredType {
        let order = class_order(q);
        let sides = sides.map(|side| side.map(|t| top_where_not_held(t.unwrap_or(InferredType::Unknown), order)));
        let passed = |other: &Option<InferredType>| super::reducers::PassedArgs::new(vec![other.clone().unwrap_or(InferredType::Undef), InferredType::Bool]);
        let mut value = plain.clone();
        let passes = ArgCount::Exactly(2);
        let demand = super::reducers::Handed { demand: Some(super::CallDemand::Scalar), forwarded: false };
        for (side, other, asked) in [(&sides[1], &sides[0], OverloadAsk::Right), (&sides[0], &sides[1], OverloadAsk::Left)] {
            let Some(side) = side else { continue };
            value = self.operand_gives(bag, q, state, site, &Callee::Overload { op: op.into(), asked }, side, passed(other), passes, demand, value);
        }
        value
    }

    /// What an operator gives by one operand, `side`: each object it may be
    /// answers its class's overload (`callee`), `rest` where it has none;
    /// anything else it may be gives `rest`, a guess where it may be an object
    /// of a class nothing names.
    #[allow(clippy::too_many_arguments)]
    fn operand_gives(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        site: Point,
        callee: &Callee,
        side: &InferredType,
        args: super::reducers::PassedArgs,
        passes: ArgCount,
        demand: super::reducers::Handed,
        rest: InferredType,
    ) -> InferredType {
        if matches!(side, InferredType::Never) {
            return side.clone();
        }
        if holds_solver_name(side) {
            use super::solver::engine as eng;
            let home = eng::SendCall::home_of(callee, bag);
            let call = eng::SendCall { site, callee: callee.clone(), args, passes, demand, home, cases: Vec::new(), otherwise: Some(rest) };
            return eng::mint_aux(side.clone(), eng::AuxOp::Send(Box::new(call)));
        }
        let mut guessed = side.receiver_is_open();
        let mut plainly = guessed || side.may_be_absent();
        let mut gives = Vec::new();
        for arm in side.receiver_arms() {
            match arm.is_object() {
                true => gives.push(self.overload_gives(bag, q, state, site, callee, arm.clone(), args.clone(), passes, demand, &rest)),
                false => {
                    plainly = true;
                    guessed |= !arm.is_text_or_number();
                }
            }
        }
        if guessed {
            gives.push(rest.clone().beside_an_overload());
        }
        if plainly {
            gives.push(rest);
        }
        crate::model::file_analysis::join_all(&gives, class_order(q)).unwrap_or(InferredType::Unknown)
    }

    /// What the operator `callee` names gives on the object `recv`: what its
    /// class's overload answers, `rest` where it has none. An object that
    /// may be of a class below may run that class's (`versions_below`).
    #[allow(clippy::too_many_arguments)]
    fn overload_gives(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        site: Point,
        callee: &Callee,
        recv: InferredType,
        args: super::reducers::PassedArgs,
        arity: ArgCount,
        demand: super::reducers::Handed,
        rest: &InferredType,
    ) -> InferredType {
        let (Callee::Overload { op, asked }, Some(ctx)) = (callee, q.context) else { return rest.clone() };
        let steps = crate::model::conventions::overload_steps(op, *asked);
        let below = or_below(&recv);
        if ctx.index.holds_exits() {
            // A class or parent another file holds may have an overload Perl
            // tries ahead of the one found here, and so may a class below.
            let sure = below.is_none() && recv.class_name().is_some_and(|c| class_overloads(bag, ctx, c, &steps[0].method()));
            if !sure {
                let question = super::solver::engine::Question::Call(callee.clone());
                return hold_exit(q, question, Some(recv), args, arity, demand, Some(rest.clone()));
            }
        }
        // Of the classes an object is of at once, one that overloads is the one
        // whose version runs, as for a method (`dispatch_on_each_class`).
        if let Some(whole @ InferredType::AllOf(_)) = recv.defined_part() {
            let overloads = |t: &&InferredType| {
                let Some(class) = t.class_name() else { return false };
                let has = |c: &String| overload_step(bag, ctx, c, &steps).is_some();
                class_family(ctx, class).is_none_or(|family| family.iter().any(has))
            };
            let answers: Vec<_> =
                whole.facts().iter().filter(overloads).map(|on| self.overload_gives(bag, q, state, site, callee, on.clone(), args.clone(), arity, demand, rest)).collect();
            return crate::model::file_analysis::join_all(&answers, class_order(q)).unwrap_or_else(|| rest.clone());
        }
        let versions = match below {
            Some(class) if !ctx.index.holds_exits() => {
                let names: Vec<String> = steps.iter().map(|s| s.method()).collect();
                match versions_below(bag, ctx, class, &names) {
                    // Asked one by one, classes with no overload among them
                    // would each give `rest`.
                    Versions::Each(_) if !class_family(ctx, class).is_some_and(|f| f.iter().any(|c| names.iter().any(|n| class_overloads(bag, ctx, c, n)))) => Versions::One,
                    versions => versions,
                }
            }
            _ => Versions::One,
        };
        let mut answers = Vec::new();
        match versions {
            Versions::Each(asked) => {
                for Asked { on, object } in asked {
                    let (on, object) = (object_as(&recv, on), object_as(&recv, object));
                    answers.push(self.overload_version(bag, q, state, site, callee, &steps, on, &object, args.clone(), arity, demand, rest));
                }
            }
            versions => {
                if matches!(versions, Versions::TooMany) {
                    answers.push(InferredType::Unknown);
                }
                let object = recv.clone();
                answers.push(self.overload_version(bag, q, state, site, callee, &steps, recv, &object, args, arity, demand, rest));
            }
        }
        crate::model::file_analysis::join_all(&answers, class_order(q)).unwrap_or(InferredType::Unknown)
    }

    /// `overload_gives` by the version `recv`'s own class runs: the first of
    /// `steps` it has. `object` is what it answers for where it gives the
    /// object back (`dispatch_version`).
    #[allow(clippy::too_many_arguments)]
    fn overload_version(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        site: Point,
        callee: &Callee,
        steps: &[crate::model::conventions::OverloadStep<'_>],
        recv: InferredType,
        object: &InferredType,
        args: super::reducers::PassedArgs,
        arity: ArgCount,
        demand: super::reducers::Handed,
        rest: &InferredType,
    ) -> InferredType {
        let (Callee::Overload { op, asked }, Some(ctx), Some(class)) = (callee, q.context, recv.class_name().map(str::to_string)) else {
            return rest.clone();
        };
        let Some(step) = overload_step(bag, ctx, &class, steps) else {
            let declared = |c: &str| crate::model::file_analysis::class_declared(c, ctx.symbols, ctx.index.lookup());
            return match crate::model::file_analysis::ancestry_closed(&class, ctx.package_parents, ctx.index.lookup(), &declared) {
                true => rest.clone(),
                // A parent nobody can read may have one.
                false => rest.clone().beside_an_overload(),
            };
        };
        match step.gives {
            OverloadGives::Plain => return rest.clone(),
            OverloadGives::Object => return object.clone(),
            OverloadGives::Returned | OverloadGives::Either => {}
        }
        let args = match step.passes_number(op) {
            true => super::reducers::PassedArgs::new(vec![InferredType::Numeric, InferredType::Bool]),
            false => args,
        };
        // The other operand's own overload runs before this `nomethod`.
        let other = args
            .clone()
            .take_first()
            .filter(|_| *asked == OverloadAsk::Left && step.is_nomethod())
            .map(|other| (other, super::reducers::PassedArgs::new(vec![recv.clone(), InferredType::Bool])));
        let method = Callee::Method { name: step.method(), lookup: Lookup::Named(class), constructs: false, beside: false };
        let own = self.dispatch_version(bag, q, state, site, &method, Some(recv), Some(object), args, arity, demand).unwrap_or(InferredType::Unknown);
        let own = match step.gives {
            OverloadGives::Either => crate::model::file_analysis::join(&own, object, class_order(q)),
            _ => own,
        };
        match other {
            Some((other, swapped)) => {
                let theirs = Callee::Overload { op: op.clone(), asked: OverloadAsk::BeforeNomethod };
                self.operand_gives(bag, q, state, site, &theirs, &other, swapped, arity, demand, own)
            }
            None => own,
        }
    }

    /// Whether the operator `callee` names may give its own value on `recv`:
    /// some class it may be of answers it with no method's return.
    fn may_not_overload(&self, bag: &WitnessBag, q: &ReducerQuery, callee: &Callee, recv: &InferredType) -> bool {
        let answered = |class: &str| self.asked_on(bag, q, callee, Some(class)).is_some();
        // Of several classes at once, the one that overloads answers.
        !recv.facts().iter().any(|on| match or_below(on) {
            Some(class) => q.context.and_then(|ctx| class_family(ctx, class)).is_some_and(|family| family.iter().all(|c| answered(c))),
            None => on.class_name().is_some_and(answered),
        })
    }

    /// The question a call of `callee` on a receiver of `class` puts to it.
    fn asked_on(&self, bag: &WitnessBag, q: &ReducerQuery, callee: &Callee, class: Option<&str>) -> Option<WitnessAttachment> {
        match callee {
            Callee::Overload { op, asked } => {
                let class = class?;
                let steps = crate::model::conventions::overload_steps(op, *asked);
                // Where the operator's value is that method's and no more.
                let step = overload_step(bag, q.context?, class, &steps).filter(|s| s.gives == OverloadGives::Returned && !s.is_nomethod())?;
                Some(WitnessAttachment::returns_of(class.to_string(), step.method()))
            }
            callee => callee.asked_on(class),
        }
    }

    /// The call `send` names on `receiver`, one its system's base can be.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_send(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, call: &super::solver::engine::SendCall, receiver: InferredType, args: super::reducers::PassedArgs, passes: ArgCount) -> trail::Answered<Option<InferredType>> {
        match &call.otherwise {
            Some(rest) => {
                let counted = trail::asks(&call.callee, receiver.class_name());
                counted.gives(Some(self.overload_gives(bag, q, state, call.site, &call.callee, receiver, args, passes, call.demand, rest)))
            }
            None => self.dispatch_invoke(bag, q, state, call.site, &call.callee, Some(receiver), args, passes, call.demand),
        }
    }

    /// The value of an `Invoke`: materialize the receiver and arguments,
    /// pick the lookup attachment, and query it with the receiver's full
    /// type and the argument types substituted.
    #[allow(clippy::too_many_arguments)]
    fn invoke(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        site: Point,
        callee: &Callee,
        receiver: Option<&WitnessAttachment>,
        args: Option<&[CallArg]>,
        demand: Option<super::SiteDemand>,
    ) -> Option<InferredType> {
        // `$obj->$m`: each name `$m` may hold is the call that name spells.
        // One the reader of this file's answer knows (a parameter) is its
        // to look up. A callable is run as it stands, below.
        let mut spelled_by_reader = None;
        if let Callee::Held { method, writer } = callee {
            match self.operand(bag, q, state, site, method) {
                Some(m @ Operand::Waits(_)) => {
                    spelled_by_reader = q.context.is_some_and(|c| c.index.holds_exits()).then(|| (m.handed_on(), writer.clone()));
                }
                Some(Operand::Known(m)) if m.receiver_arms().iter().any(|a| a.written_text().is_some()) => {
                    return m.dispatch_over_arms(class_order(q), |arm| {
                        let named = Callee::spelled(arm.written_text()?, writer.as_deref())?;
                        self.invoke(bag, q, state, site, &named, receiver, args, demand)
                    });
                }
                Some(Operand::Known(_)) | None => {}
            }
        }
        // A call of nobody's callable has no answer for its receiver or its
        // arguments to change.
        if q.context.is_some_and(|ctx| nobodys(ctx, callee)) {
            return None;
        }
        // The demand the call puts on its callee: its own, or the one its
        // own caller put on the callable it returns from.
        // Forwarding is not a read: the callee reads it if its answer
        // turns on it, and that read is this query's (`ReducerQuery::handed`).
        let demand = match demand {
            Some(super::SiteDemand::Is(d)) => super::reducers::Handed { demand: Some(d), forwarded: false },
            Some(super::SiteDemand::Caller) => super::reducers::Handed { demand: q.keyed().demand, forwarded: true },
            None => super::reducers::Handed::NONE,
        };
        // A call that cannot come back has no value to look up.
        if self.invoke_ends(bag, q, state, site, callee, receiver, EndsAsk::Ends).is_some_and(|e| !e.completes()) {
            return Some(InferredType::Never);
        }
        if let Callee::Runs(att) = callee {
            let held = self.operand(bag, q, state, site, att)?;
            let run = |callable: &InferredType| {
                // The call is still on its way: it entered a name for the
                // callable, and the callable is what reads the arguments.
                let args = q.args().passed_values();
                match bag.called(callable.callable_return_edge()?) {
                    super::CalledAt::Here(runs) => {
                        let runs = Called::looked_up(bag, q.context, runs);
                        let sub_q = q.calling(&runs, args, q.arity_hint());
                        self.query_rec(bag, &sub_q, state).handed_on()
                    }
                    super::CalledAt::In(file) => self.run_in_its_file(bag, q, state, file, callable, None, args, q.arity_hint(), super::reducers::Handed::NONE),
                }
            };
            return match held {
                Operand::Known(t) => t.run_over_arms(class_order(q), run),
                // TODO(waited-callee): which callable a waited arm is, is its
                // system's to say, and no term calls one.
                Operand::Waits(t) => InferredType::joined_answers(t.known_arms().map(run).chain([None]).collect(), class_order(q)),
            };
        }
        let recv = receiver.and_then(|r| self.operand(bag, q, state, site, r)).map(Operand::handed_on);
        // The class of an invocant nobody supplied picks the method here:
        // a subclass caller may reach another one.
        if recv.as_ref().is_some_and(InferredType::names_invocant)
            && matches!(callee, Callee::Method { lookup: Lookup::Receiver, .. } | Callee::Construct { lookup: Lookup::Receiver })
        {
            state.went_through_invocant();
        }
        // A receiver the solver holds by name: the call is a term of its
        // system, a case per class the receiver may be.
        let held_receiver = matches!(callee, Callee::Method { lookup: Lookup::Receiver, .. } | Callee::Construct { lookup: Lookup::Receiver }) && recv.as_ref().is_some_and(holds_solver_name);
        let held = match held_receiver {
            true => recv.clone(),
            false => None,
        };
        // A lookup that never reads the receiver (`$self->Parent::m`,
        // `SUPER::m`, `$self->$cb`) hands it on as it hands on an argument: a
        // name the solver holds stays a name, so the callee's `$self` is the
        // receiver as passed (a stored system's free receiver among them).
        let hands_on = spelled_by_reader.is_some()
            || matches!(callee, Callee::Value(_) | Callee::Held { .. } | Callee::Method { lookup: Lookup::Named(_) | Lookup::Super { .. } | Lookup::Next { .. }, .. });
        let recv = match held_receiver {
            true => None,
            false => recv.map(|t| match hands_on {
                // A callable is passed the string itself (`'s'->$cb`): only a
                // method is looked up on the class it names.
                true if matches!(callee, Callee::Value(_) | Callee::Held { .. }) => top_where_not_held(t, class_order(q)),
                true => invocant_where_not_held(t, class_order(q)),
                false => t.into_top_where_unsolved(class_order(q)).into_invocant(),
            }),
        };
        // Positional argument types up to the first spread; an operand that
        // types nothing holds its position as `Unknown`. A named argument
        // fills no place: the places after it count without it, and it goes
        // to the parameter that takes its name (`Takes`).
        let mut arg_types = super::reducers::PassedArgs::default();
        // How many values the call surely passes, whether they are all of
        // them, and whether the next one's place is known.
        let (mut least, mut whole, mut placed) = (0, args.is_some(), true);
        // A list only the asker can measure is one entry of what a held call
        // is asked with, and gives its values once the asker's are put in
        // (`PassedArgs::measured`).
        let holds = q.context.is_some_and(|c| c.index.holds_exits());
        let mut names: Vec<(String, InferredType)> = Vec::new();
        for a in args.unwrap_or_default() {
            let before = arg_types.len();
            let mut counted = true;
            match a {
                CallArg::Named { key, value } => {
                    names.push((key.clone(), self.operand(bag, q, state, site, value).map_or(InferredType::Unknown, Operand::handed_on)));
                }
                CallArg::Unpack { value, fills } => {
                    let known = match self.operand(bag, q, state, site, value) {
                        Some(Operand::Known(t)) => unpacked(&t, *fills),
                        // Its names are counted as unknown below.
                        Some(Operand::Waits(_)) | None => None,
                    };
                    let all = known.as_ref().is_some_and(|k| k.whole);
                    if let Some(Unpacking { places, names: named, .. }) = known {
                        if !placed || !all {
                            least += places.len();
                        }
                        if placed {
                            arg_types.extend(places);
                        }
                        names.extend(named);
                    }
                    // A name it may give is unknown, not unpassed: the call
                    // passes more than is counted here.
                    if !all {
                        counted = false;
                        placed &= *fills == super::Unpacked::Names;
                    }
                }
                // Past a spread nothing measured no place is known.
                _ if !placed => least += a.least_passed(),
                CallArg::One(att) => arg_types.push_one(
                    self.operand(bag, q, state, site, att).map_or(InferredType::Unknown, Operand::handed_on),
                ),
                // A list whose length is known at this read gives its
                // values in its places (`f(@pair)`, `m(x => @_)` under the
                // call that entered the body); any other spread leaves the
                // places after it, and the arity, unknown.
                CallArg::Spread(att) => {
                    let t = self.operand(bag, q, state, site, att).map(Operand::handed_on);
                    match t.as_ref().and_then(|t| measured_spread(t, class_order(q))) {
                        Some(values) => arg_types.extend(values),
                        None if holds => {
                            arg_types.push_entry(t.unwrap_or(InferredType::Unknown), crate::model::file_analysis::EntryGives::List);
                            counted = false;
                        }
                        None => {
                            // What it surely starts with has its places.
                            let start = t.as_ref().map_or(&[][..], known_start);
                            least += start.len();
                            arg_types.extend(start.iter().map(|h| h.open().into_owned()));
                            (counted, placed) = (false, false);
                        }
                    }
                }
                // The callable's own `@_`: its values where they read, else
                // as many unknowns as the call that entered it left there.
                // An unknown call that call passed counts as the one value it
                // was counted as there, still open to being a list.
                CallArg::Window { value, scope } => {
                    let stands = self.operand(bag, q, state, site, value).map(Operand::handed_on);
                    let read = stands.as_ref().and_then(|t| measured_spread(t, class_order(q)));
                    let mut as_written = || {
                        let q = q.counted_as_written()?;
                        self.operand(bag, &q, state, site, value).and_then(|t| measured_spread(&t.handed_on(), class_order(&q)))
                    };
                    if let Some(values) = read {
                        arg_types.extend(values);
                    } else if let Some(t) = stands.filter(|t| holds && t.is_pending()) {
                        arg_types.push_entry(t, crate::model::file_analysis::EntryGives::List);
                        counted = false;
                    } else if let Some(values) = as_written() {
                        values.into_iter().for_each(|t| arg_types.push_entry(t, crate::model::file_analysis::EntryGives::Call));
                    } else if let Some(n) = window_length(bag, q, site, value, *scope) {
                        arg_types.extend(std::iter::repeat_n(InferredType::Unknown, n));
                    } else if holds {
                        arg_types.push_entry(InferredType::Unknown, crate::model::file_analysis::EntryGives::List);
                        counted = false;
                    } else {
                        (counted, placed) = (false, false);
                    }
                }
                // A call counts as written, one place, as the arity an arm
                // is picked by. A list whose value is measured (`qw(a b)`,
                // `1..3`) gives its values in their places, as a spread does;
                // any other (`grep { … } @x`) may give none, so it adds
                // nothing to the arity. The window lists either by what it
                // gives (`passed_list`).
                CallArg::MayGiveList(e) => {
                    use crate::model::file_analysis::EntryGives;
                    let t = self.operand(bag, q, state, site, &e.value).map_or(InferredType::Unknown, Operand::handed_on);
                    let gives = t.gives(e.gives);
                    let values = (gives == EntryGives::List).then(|| measured_spread(&t, class_order(q))).flatten();
                    match values {
                        Some(values) => arg_types.extend(values),
                        None => {
                            counted = gives != EntryGives::List;
                            arg_types.push_entry(t, e.gives);
                        }
                    }
                }
            }
            match counted {
                true => least += arg_types.len() - before,
                false => whole = false,
            }
        }
        arg_types.name(names);
        let count = ArgCount::of_call(least, whole);
        if let Some((name, writer)) = spelled_by_reader {
            arg_types.push_first(name);
            return Some(hold_exit(q, super::solver::engine::Question::Spelled { writer }, recv, arg_types, count, demand, None));
        }
        if let Some(base) = held {
            let call = super::solver::engine::SendCall {
                site,
                callee: callee.clone(),
                args: arg_types,
                passes: count,
                demand,
                home: super::solver::engine::SendCall::home_of(callee, bag),
                cases: Vec::new(),
                otherwise: None,
            };
            return Some(super::solver::engine::mint_aux(base, super::solver::engine::AuxOp::Send(Box::new(call))));
        }
        // A bare call in a body that elides the receiver: the class's member
        // (its own or inherited, in any file) hides every free function of
        // the name, with the class itself as the receiver.
        if let Callee::Function { name, member_of: Some(class), .. } = callee {
            let method = Called::looked_up(bag, q.context, WitnessAttachment::returns_of(class.clone(), name.clone()));
            let on = Some(InferredType::ClassName((**class).into()));
            let sub_q = q.calling(&method, arg_types.clone(), count)
                .handed(demand)
                .with_receiver(self_receiver(on.clone(), q.context));
            let member = self.query_rec(bag, &sub_q, state).handed_on().map(|t| settle_self(state, t, sub_q.keyed().receiver.as_ref(), on.as_ref(), None, &arg_types, class_order(q)));
            if member.is_some() {
                return member;
            }
        }
        self.dispatch_on_each(bag, q, state, site, callee, recv, arg_types, count, demand)
    }

    /// A receiver lookup dispatches on each value the receiver may be, with
    /// that arm as the receiver its method sees; any other call is dispatched
    /// once.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_on_each(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        site: Point,
        callee: &Callee,
        recv: Option<InferredType>,
        arg_types: super::reducers::PassedArgs,
        count: ArgCount,
        demand: super::reducers::Handed,
    ) -> Option<InferredType> {
        match (callee, recv) {
            // No value reaches the call, so none comes back: the join of its
            // cases over a receiver with no arms (the solver's `Send`).
            (Callee::Method { lookup: Lookup::Receiver, .. } | Callee::Construct { lookup: Lookup::Receiver }, Some(InferredType::Never)) => Some(InferredType::Never),
            // A receiver that may be a value nothing types may run any
            // method of the name: the call answers open beside what its known
            // arms answer, as an untyped arm joins (and the same as a call on
            // a receiver nothing types at all).
            (Callee::Method { lookup: Lookup::Receiver, .. } | Callee::Construct { lookup: Lookup::Receiver }, Some(t)) => {
                t.dispatch_over_arms(class_order(q), |arm| {
                    self.dispatch_invoke(bag, q, state, site, callee, Some(arm.clone()), arg_types.clone(), count, demand).answer()
                })
            }
            (_, recv) => self.dispatch_invoke(bag, q, state, site, callee, recv, arg_types, count, demand).answer(),
        }
    }

    /// An `Invoke` on one materialized receiver. An object that may be of any
    /// class below the one it names (`or_below`) may run any version of the
    /// method the file or the index knows there, each asked on the objects
    /// that run it (`versions_below`).
    #[allow(clippy::too_many_arguments)]
    fn dispatch_invoke(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        site: Point,
        callee: &Callee,
        recv: Option<InferredType>,
        arg_types: super::reducers::PassedArgs,
        arity: ArgCount,
        demand: super::reducers::Handed,
    ) -> trail::Answered<Option<InferredType>> {
        let counted = trail::asks(callee, recv.as_ref().and_then(|on| on.class_name()));
        let _call = state.trail.calls(bag.id(), site, &counted);
        counted.gives(self.dispatch_as(bag, q, state, site, callee, recv, None, arg_types, arity, demand))
    }

    /// [`Self::dispatch_invoke`] on one class of the object `whole`, which a
    /// method that returns its own object gives back.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_as(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        site: Point,
        callee: &Callee,
        recv: Option<InferredType>,
        whole: Option<&InferredType>,
        arg_types: super::reducers::PassedArgs,
        arity: ArgCount,
        demand: super::reducers::Handed,
    ) -> Option<InferredType> {
        let Some(recv) = recv else { return self.dispatch_version(bag, q, state, site, callee, None, None, arg_types, arity, demand) };
        if let (Callee::Method { lookup: Lookup::Receiver, .. } | Callee::Construct { lookup: Lookup::Receiver }, Some(whole @ InferredType::AllOf(_))) =
            (callee, recv.defined_part())
        {
            return self.dispatch_on_each_class(bag, q, state, site, callee, whole, arg_types, arity, demand);
        }
        let (versions, open) = match (callee, q.context, or_below(&recv)) {
            (Callee::Method { name, lookup: Lookup::Receiver, .. }, Some(ctx), Some(class)) if !ctx.index.holds_exits() => {
                (versions_below(bag, ctx, class, std::slice::from_ref(name)), may_run_unseen_version(bag, ctx, class, name))
            }
            _ => (Versions::One, false),
        };
        let open = open || matches!(versions, Versions::TooMany);
        let answer = match versions {
            Versions::One | Versions::TooMany => self.dispatch_version(bag, q, state, site, callee, Some(recv), whole, arg_types, arity, demand),
            Versions::Each(asked) => {
                crate::util::ghost_stats::count("dispatch.versions");
                let answers: Vec<_> = asked
                    .into_iter()
                    .map(|Asked { on, object }| {
                        let (on, object) = (object_as(&recv, on), object_as(&recv, object));
                        self.dispatch_version(bag, q, state, site, callee, Some(on), Some(whole.unwrap_or(&object)), arg_types.clone(), arity, demand).unwrap_or(InferredType::Unknown)
                    })
                    .collect();
                crate::model::file_analysis::join_all(&answers, class_order(q))
            }
        };
        if !open {
            return answer;
        }
        Some(match answer {
            Some(t) => crate::model::file_analysis::join(&t, &InferredType::Unknown, class_order(q)),
            None => InferredType::Unknown,
        })
    }

    /// A call on `whole`, an object of several classes at once: each class
    /// that has the method may be the one whose version runs, so what those
    /// answer joins, and a class without it says nothing. A construction
    /// makes an object of all of them.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_on_each_class(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        site: Point,
        callee: &Callee,
        whole: &InferredType,
        arg_types: super::reducers::PassedArgs,
        arity: ArgCount,
        demand: super::reducers::Handed,
    ) -> Option<InferredType> {
        let constructs = matches!(callee, Callee::Construct { .. });
        // Which classes have the method is the index's to say, so under one
        // that holds its exits the whole call is asked of it.
        if !constructs && q.context.is_some_and(|c| c.index.holds_exits()) {
            let question = super::solver::engine::Question::Call(callee.clone());
            return Some(hold_exit(q, question, Some(whole.clone()), arg_types, arity, demand, None));
        }
        let mut answers = Vec::new();
        for class in whole.facts() {
            answers.extend(self.dispatch_as(bag, q, state, site, callee, Some(class.clone()), Some(whole), arg_types.clone(), arity, demand));
        }
        match constructs {
            true => InferredType::all_of(answers, class_order(q)),
            false => crate::model::file_analysis::join_all(&answers, class_order(q)),
        }
    }

    /// The version of the callee the receiver's own class answers: pick the
    /// lookup attachment and query it with the receiver and argument types
    /// substituted. A method that returns its own object gives `object`, the
    /// receiver where none is told.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_version(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        site: Point,
        callee: &Callee,
        mut recv: Option<InferredType>,
        object: Option<&InferredType>,
        arg_types: super::reducers::PassedArgs,
        arity: ArgCount,
        demand: super::reducers::Handed,
    ) -> Option<InferredType> {
        // The classes a lookup starts at, in the order they answer, each
        // with the receiver a method found there runs on.
        let lookup_classes = |lookup: &Lookup, recv: &Option<InferredType>| -> Vec<(String, Option<InferredType>)> {
            let on = |class: String| (class, recv.clone());
            match lookup {
                Lookup::Receiver => {
                    let targets = recv.as_ref().map(|t| looks_in(q, t)).unwrap_or_default();
                    targets.into_iter().map(|t| (t.class, Some(t.receiver))).collect()
                }
                Lookup::Super { writer } | Lookup::Next { writer } => match q.context {
                    Some(ctx) => crate::model::file_analysis::parents_of(
                        writer,
                        ctx.package_parents,
                        ctx.index.lookup(),
                        ctx.rails,
                    )
                    .into_iter()
                    .map(on)
                    .collect(),
                    None => Vec::new(),
                },
                Lookup::Named(class) => vec![on(class.clone())],
            }
        };
        let looked_up = |named| Called::looked_up(bag, q.context, named);
        let lookups: Vec<(Called, _)> = match callee {
            // A construction's value is an instance of the class it names,
            // whatever its constructor declares: no constructor here answers
            // anything else, so the constructor is navigation's to find
            // (`resolve_constructor_in_ancestors`), never the value's.
            // A construction on the receiver's class (`new static`, `cls()`)
            // keeps that class's marks and none of the receiver value's.
            Callee::Construct { lookup } => {
                let (class, on) = lookup_classes(lookup, &recv).into_iter().next()?;
                // Exactly the class where the receiver is (`new Lib`), and
                // of it or a child where the receiver may be of one (`new
                // static`).
                let exact = matches!(lookup, Lookup::Named(_)) || on.as_ref().and_then(InferredType::object_of).is_some_and(|of| of.exact);
                let marks = match lookup {
                    Lookup::Receiver => recv.as_ref().map(InferredType::class_marks).unwrap_or_default(),
                    _ => Vec::new(),
                };
                let made = WitnessAttachment::made_of(&class);
                // A class this file declares says here what it is made with.
                let said_here = bag.iter_attachment(&made).next().is_some();
                let elsewhere = !q.context.is_some_and(|c| c.symbols.types_named(&class).next().is_some());
                let made = (said_here || elsewhere).then(|| looked_up(made)).and_then(|made| {
                    self.query_rec(bag, &q.calling(&made, arg_types.clone(), arity).handed(demand), state).handed_on()
                });
                // One whose arguments decide nothing is the class alone, which
                // keeps that it is exactly that class.
                let object = ObjectOf { class, exact, supposed: false };
                return Some(InferredType::branded(self.filled_from(bag, q, state, InferredType::ClassName(object), made), marks));
            }
            Callee::Method { name, lookup, .. } => {
                // A call with no typed receiver still blesses into the class
                // it dispatched on (`Foo->new`, a plugin-declared class).
                if recv.is_none() {
                    if let Lookup::Named(class) | Lookup::Super { writer: class } | Lookup::Next { writer: class } = lookup {
                        recv = Some(InferredType::ClassName(class.as_str().into()));
                    }
                }
                lookup_classes(lookup, &recv)
                    .into_iter()
                    .map(|(package, on)| (looked_up(WitnessAttachment::returns_of(package, name.clone())), on))
                    .collect()
            }
            Callee::Function { name, local: None, constructs, fallback, .. } => {
                let ask = FreeAsk::Returns { constructs: constructs.clone() };
                let free = FreeName { name, fallback: fallback.as_deref(), written_in: None };
                return self.free_name(bag, q, state, free, &ask, arity, demand, recv, &arg_types);
            }
            Callee::Bare { package, name } => {
                match q.context.filter(|c| c.index.answering().is_some()).and_then(|c| c.declarer_of(package, name)) {
                    // Known, the call is a qualified one.
                    Some((owner, remote)) => vec![(looked_up(WitnessAttachment::returns_of(owner, remote)), recv.clone())],
                    None => {
                        let free = FreeName { name, fallback: None, written_in: Some(package) };
                        return self.free_name(bag, q, state, free, &FreeAsk::Returns { constructs: None }, arity, demand, recv, &arg_types);
                    }
                }
            }
            Callee::Function { local: Some(sid), .. } => vec![(looked_up(WitnessAttachment::Symbol(*sid)), recv.clone())],
            Callee::Code(code) => {
                let this = recv.clone().map(InferredType::into_bare);
                let args = arg_types.on(&recv, &this);
                let sub_q = q.derive(q.attachment).same_call(args, arity).handed(demand).with_receiver(this);
                return match self.plugin_code(bag, &sub_q, state, code) {
                    ReducedValue::Type(t) => Some(t),
                    ReducedValue::Effects(_) | ReducedValue::None => None,
                };
            }
            Callee::Package { package, name, over } => {
                let ctx = q.context?;
                // An index held for its reader leaves what another file says
                // to the reader.
                if ctx.index.holds_exits() && !defines_member_here(bag, package, crate::model::file_analysis::NamespaceId::CALLABLES, name) {
                    let question = super::solver::engine::Question::Call(callee.clone());
                    return Some(hold_exit(q, question, recv, arg_types, arity, demand, None));
                }
                let Some((owner, remote)) = package_sub(bag, ctx, package, name) else {
                    if demand.forwarded {
                        q.demand();
                    }
                    return perls_own_value(ctx, package, name, over.as_deref()?, demand.demand).map(|kind| BagType::from(super::StatedType::from(kind)).handed_on().clone());
                };
                vec![(looked_up(WitnessAttachment::returns_of(owner, remote)), recv.clone())]
            }
            Callee::Runs(_) | Callee::Overload { .. } => unreachable!("answered before a lookup"),
            Callee::Value(att) | Callee::Held { method: att, .. } => {
                let called = self.operand(bag, q, state, site, att)?.handed_on();
                return self.call_value(bag, q, state, &called, recv, arg_types, arity, demand);
            }
        };
        // SUPER walks the writer's parents in MRO order: the first that
        // answers is the method Perl would run.
        let found = state.first_answering(&lookups, |state, (called, on)| {
            let this = self_receiver(on.clone(), q.context);
            let args = arg_types.clone().on(on, &this);
            let sub_q = q.calling(called, args, arity).handed(demand).with_receiver(this);
            self.query_rec(bag, &sub_q, state).handed_on().map(|t| settle_self(state, t, sub_q.keyed().receiver.as_ref(), on.as_ref(), object, &arg_types, class_order(q)))
        });
        let looked_up = |att: &WitnessAttachment| lookups.iter().any(|(called, _)| called.attachment() == att);
        // Under an index that holds its exits, a method no class here
        // answers is the call's exit, not the member's: the reader's own
        // dispatch then runs what follows the lookup (overrides, the
        // constructor's class, the invocant settled), as it would here.
        // A constructor that waits on any question is the call's exit too:
        // what it blesses into where that question says nothing is read off
        // this dispatch.
        if let (Callee::Method { constructs, .. }, Some(t @ InferredType::Pending { pass })) = (callee, &found) {
            use super::solver::engine as eng;
            let exit = q.context.is_some_and(|c| c.index.holds_exits())
                && eng::aux_of(*pass).is_some_and(|a| match &a.op {
                    _ if *constructs => eng::holds_a_question(t),
                    eng::AuxOp::Ask(ask) => match &ask.question {
                        eng::Question::Read(att) => looked_up(att),
                        eng::Question::Call(Callee::Method { name, lookup: Lookup::Named(owner), .. }) => {
                            looked_up(&WitnessAttachment::returns_of(owner.clone(), name.clone()))
                        }
                        _ => false,
                    },
                    _ => false,
                });
            if exit {
                // The member's exit stays: its remembered answer names it for
                // the next call here, and the recording ends with its scope.
                let question = super::solver::engine::Question::Call(callee.clone());
                return Some(hold_exit(q, question, recv, arg_types, arity, demand, None));
            }
        }
        let found = match callee {
            // The classes below are the index's to say, so under one that
            // holds its exits the call is asked of it again, and what this
            // file answers stands where it says nothing.
            Callee::Method { lookup: Lookup::Receiver, .. } if recv.as_ref().is_some_and(|r| or_below(r).is_some()) && q.context.is_some_and(|c| c.index.holds_exits()) => {
                let question = super::solver::engine::Question::Call(callee.clone());
                return Some(hold_exit(q, question, recv, arg_types, arity, demand, found));
            }
            _ => found,
        };
        let constructs = matches!(callee, Callee::Method { constructs: true, .. });
        if !constructs {
            return found;
        }
        let class = match object.or(recv.as_ref()) {
            Some(whole @ InferredType::AllOf(_)) => Some(whole.clone()),
            one => one.and_then(InferredType::object_of).map(InferredType::ClassName),
        };
        let Some(class) = class else { return found };
        // `SUPER::new` where nothing here declares the parent
        // (`Selenium::Remote::Driver::new` in a class whose parent is loaded
        // at run time) runs a constructor nobody can see.
        let unseen = matches!(callee, Callee::Method { lookup: Lookup::Super { .. } | Lookup::Next { .. }, .. });
        Some(self.constructed_on(bag, q, class, found, unseen))
    }

    /// What calling the value `called` answers, on `recv` where the call has
    /// an invocant (`$obj->$cb(…)`). One only the asker knows (a callback the
    /// body is passed) is the asker's to call: the call is held as a question.
    #[allow(clippy::too_many_arguments)]
    fn call_value(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        called: &InferredType,
        recv: Option<InferredType>,
        args: super::reducers::PassedArgs,
        arity: ArgCount,
        demand: super::reducers::Handed,
    ) -> Option<InferredType> {
        if called.is_pending() && q.context.is_some_and(|c| c.index.holds_exits()) {
            let question = super::solver::engine::Question::Value { on: recv.is_some() };
            let args = match recv {
                Some(recv) => args.after(recv),
                None => args,
            };
            return Some(hold_exit(q, question, Some(called.clone()), args, arity, demand, None));
        }
        called.run_over_arms(class_order(q), |callable| self.run_callable(bag, q, state, callable, recv.clone(), args.clone(), arity, demand))
    }

    /// What running the one sub `callable` answers.
    #[allow(clippy::too_many_arguments)]
    fn run_callable(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, callable: &InferredType, mut recv: Option<InferredType>, mut args: super::reducers::PassedArgs, mut arity: ArgCount, demand: super::reducers::Handed) -> Option<InferredType> {
        // Whatever body it has, its type is all anything here can read.
        if let Some(signature) = callable.signature() {
            return Some(signature.returns().clone()).filter(|t| t.is_known());
        }
        let Some(runs) = callable.callable_return_edge() else {
            return self.run_named(bag, q, state, callable, args, arity, demand);
        };
        let target = match bag.called(runs) {
            super::CalledAt::Here(runs) => Called::looked_up(bag, q.context, runs),
            super::CalledAt::In(file) => return self.run_in_its_file(bag, q, state, file, callable, recv, args, arity, demand),
        };
        let named = match target.attachment() {
            WitnessAttachment::Symbol(sub) => q.context.is_some_and(|ctx| {
                use crate::model::file_analysis::SymKind;
                let sub = ctx.symbols.get(sub.0 as usize);
                sub.is_some_and(|s| matches!(s.kind, SymKind::Sub | SymKind::Method) && !s.flags.contains(SymbolFlags::ANONYMOUS))
            }),
            WitnessAttachment::Member { aspect: MemberAspect::Returns | MemberAspect::Beneath(_), .. } => true,
            _ => false,
        };
        // Invoking a method through a coderef passes its invocant as the
        // first argument (`$cb->($obj, …)` for `\&Class::m`).
        if recv.is_none() && named {
            arity = args.open_first(arity, &|t| measured_spread(t, class_order(q)));
            if let Some(first) = args.take_first() {
                recv = Some(first);
                arity = arity.after_first();
            }
        }
        let this = self_receiver(recv.clone(), q.context);
        let sub_q = q.calling(&target, args.clone().on(&recv, &this), arity).handed(demand).with_receiver(this);
        let found = self.query_rec(bag, &sub_q, state).handed_on();
        found.map(|t| settle_self(state, t, sub_q.keyed().receiver.as_ref(), recv.as_ref(), None, &args, class_order(q)))
    }

    /// `callable` run in the file of source `file`, which wrote its body, on
    /// what the call passes. `None` where no index says which file that is.
    #[allow(clippy::too_many_arguments)]
    fn run_in_its_file(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, file: super::SourceMark, callable: &InferredType, recv: Option<InferredType>, args: super::reducers::PassedArgs, arity: ArgCount, demand: super::reducers::Handed) -> Option<InferredType> {
        use crate::model::file_analysis::Wrote;
        let idx = q.context?.index.answering()?;
        let held;
        let there = match idx.file_of_source(file)? {
            Wrote::OnTheWay(fa) => fa,
            Wrote::Held(cached) => {
                if !super::session::spend_consult(idx) {
                    state.refuse_consult();
                    return None;
                }
                held = idx.bag_present(&cached);
                &*held
            }
        };
        // A copy read afresh from a text that has moved since is another file.
        if there.witnesses.source() != Some(file) {
            return None;
        }
        crate::util::ghost_stats::count("callable.run_in_its_file");
        if demand.forwarded {
            q.demand();
        }
        // What is handed to another file leaves no term behind, nor does
        // what it hands back.
        let recv = recv.map(|t| self.force_crossing(bag, q.context, state, t));
        let args = super::reducers::PassedArgs::passed_like(args.iter().map(|t| self.arg_leaving(bag, q.context, state, t.clone())).collect(), args.passed_as());
        let ctx = there.bag_context_reading(super::IndexReads::new(Some(idx)));
        let sub_q = ReducerQuery::new(q.attachment, Some(&ctx));
        let t = self.run_callable(&there.witnesses, &sub_q, state, callable, recv, args, arity, demand)?;
        Some(self.force_all(&there.witnesses, sub_q.context, state, t))
    }

    /// A free name this file does not declare — `name`, then `fallback`
    /// (`Callee::Function::fallback`) — under the index `q` holds.
    #[allow(clippy::too_many_arguments)]
    fn free_name(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        free: FreeName<'_>,
        ask: &FreeAsk,
        arity_hint: ArgCount,
        demand: super::reducers::Handed,
        receiver: Option<InferredType>,
        args: &super::reducers::PassedArgs,
    ) -> Option<InferredType> {
        let FreeName { name, fallback, written_in } = free;
        let Some(ctx) = q.context.filter(|c| c.index.answering().is_some()) else {
            // The exit is a question the reader asks its own index.
            if q.context.is_some_and(|c| c.index.holds_exits()) {
                let question = super::solver::engine::Question::Call(match written_in {
                    Some(package) => super::Callee::Bare { package: package.to_string(), name: name.to_string() },
                    None => super::Callee::Function {
                        name: name.to_string(), local: None, member_of: None, constructs: None, fallback: fallback.map(Into::into), beside: false,
                    },
                });
                return Some(hold_exit(q, question, receiver, args.clone(), arity_hint, demand, None));
            }
            return None;
        };
        let names: Vec<&str> = std::iter::once(name).chain(fallback).collect();
        // The fan-out is a frame of its own, which hands no binder up, so a
        // forwarded demand is read here, on the asker's behalf.
        if demand.forwarded {
            q.demand();
        }
        // What the asker hands another file leaves no term behind.
        let receiver = receiver.map(|t| self.force_crossing(bag, q.context, state, t));
        let args = super::reducers::PassedArgs::passed_like(args.iter().map(|t| self.arg_leaving(bag, q.context, state, t.clone())).collect(), args.passed_as());
        self.free_name_cross_file(ctx, &names, ask, arity_hint, demand, receiver, &args, state)
    }

    /// The free name `names` names as the files `ctx` can see it: a module
    /// exporting it, then a pack's linkage-visible definitions — the first
    /// of `names` anything declares, in order (a bare spelling's
    /// language-ordered identities, `Callee::Function::fallback`), asked
    /// what `ask` asks of it. One ladder for every entry —
    /// `query_sub_return_type`'s cross-file half, an unresolved
    /// `Callee::Function`, and a `FreeValue` read — and the chase shares
    /// `state`, so a chase that crosses back into a file already on the
    /// path stops at the cycle guard instead of recursing through a fresh
    /// query.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn free_name_cross_file(
        &self,
        ctx: &BagContext,
        names: &[&str],
        ask: &FreeAsk,
        arity_hint: ArgCount,
        demand: super::reducers::Handed,
        receiver: Option<InferredType>,
        args: &super::reducers::PassedArgs,
        state: &mut QueryState,
    ) -> Option<InferredType> {
        let idx = ctx.index.answering()?;
        if !super::session::budget_available(idx) {
            state.refuse_consult();
            return None;
        }
        let key = (
            FanOut::Free { names: names.iter().map(|n| n.to_string()).collect(), ask: ask.clone() },
            receiver_key(&receiver),
            arity_hint,
            demand.demand,
        );
        let returns = matches!(ask, FreeAsk::Returns { .. }).then_some(Closing { order: ctx, index: Some(idx) });
        let v = state.fan_out_node(None, key, CallArgs::key_of(args, arity_hint, receiver.is_some()), None, returns, None, |state, _| {
            names.iter().enumerate().find_map(|(i, name)| {
                self.free_name_fan_out(ctx, idx, name, ask, i == 0, arity_hint, demand, receiver.clone(), args, state)
            })
            .flatten()
            .map(ReducedValue::Type)
        });
        match v {
            Some(ReducedValue::Type(t)) => Some(t),
            _ => None,
        }
    }

    /// The walk behind `free_name_cross_file`'s fan-out node, for one of
    /// its names (`first`: the ladder's first): `None` when nothing it can
    /// see declares `name` (the next name is asked), `Some(answer)` when
    /// something does — an untyped declaration still stops the ladder. Each file it decodes spends the session's consult budget, as
    /// the class ladder's candidates do.
    #[allow(clippy::too_many_arguments)]
    fn free_name_fan_out(
        &self,
        order: &BagContext,
        idx: &dyn crate::model::file_analysis::CrossFileLookup,
        name: &str,
        free: &FreeAsk,
        first: bool,
        arity_hint: ArgCount,
        demand: super::reducers::Handed,
        receiver: Option<InferredType>,
        args: &super::reducers::PassedArgs,
        state: &mut QueryState,
    ) -> Option<Option<InferredType>> {
        use crate::model::file_analysis::FileAnalysis;
        use std::sync::Arc;
        let class = free.constructs().filter(|_| first);
        let mut declared = false;
        // The declaration's answer in its own file, under the caller's
        // arity, receiver and arguments: what calling it returns, or what
        // its place holds by the end of the scope it is declared in.
        let ask = |full: &Arc<FileAnalysis>, sym: SymbolId, state: &mut QueryState| {
            let cached_ctx = full.bag_context_reading(super::IndexReads::new(Some(idx)));
            let (asked, point) = match free {
                FreeAsk::Returns { .. } => (Called::looked_up(&full.witnesses, Some(&cached_ctx), WitnessAttachment::Symbol(sym)), None),
                FreeAsk::Holds(_) => {
                    let place = full.declared_place(sym);
                    let at = binding_scope_end(&cached_ctx, &place.root).map(ReadPoint::position);
                    (Called::unwrapped(WitnessAttachment::Place(Box::new(place))), at)
                }
            };
            let q = ReducerQuery::of_call(&asked, Some(&cached_ctx), args.clone(), arity_hint)
                .at(point)
                .handed(demand)
                .with_receiver(receiver.clone());
            // A value leaving its bag leaves no term behind.
            let t = self.query_rec(&full.witnesses, &q, state).handed_on()?;
            Some(self.force_all(&full.witnesses, q.context, state, t))
        };
        // Two passes so the R4 retry can never SHADOW a later exporter's raw
        // answer: every exporter answers from its raw bag first; only when
        // ALL raw bags miss do the ones that declare the name consult the
        // enrichment overlay (fallback-on-miss — the raw bag dead-ends when
        // the closed file's return chains through ITS OWN imports).
        let mut retryable = Vec::new();
        // Which of the exporters the call runs is not known here, so that it
        // never comes back is what all of them have to say.
        let mut never = None;
        for module_name in idx.find_exporters(name) {
            // Every candidate file registered under the exporter's name — a
            // split exporter's sub lives in whichever file defines it.
            for cached in idx.visible_def_candidates(&module_name, Acquire::Land) {
                if !super::session::spend_consult(idx) {
                    state.refuse_consult();
                    return Some(None);
                }
                let full = idx.bag_present(&cached);
                let Some(sym) = free.declared_in(&full, name, first, |_| true) else {
                    continue;
                };
                declared = true;
                match state.noting_refusal(|state| ask(&full, sym, state)) {
                    (Some(t), _) if t.is_never() => never = Some(t),
                    (Some(t), _) => return Some(Some(t)),
                    (None, true) => return Some(None),
                    (None, false) => retryable.push(cached),
                }
            }
        }
        if never.is_some() && retryable.is_empty() {
            return Some(never);
        }
        for cached in retryable {
            crate::util::ghost_stats::count("consult.imported_sub_return");
            if !idx.serves_enriched() {
                break;
            }
            if !super::session::spend_consult(idx) {
                state.refuse_consult();
                return Some(None);
            }
            let full = idx.bag_present(&cached);
            let enriched = idx.enriched_present(&cached);
            if enriched.witnesses.id() == full.witnesses.id() {
                continue;
            }
            let Some(sym) = free.declared_in(&enriched, name, first, |_| true) else {
                continue;
            };
            match state.noting_refusal(|state| ask(&enriched, sym, state)) {
                (Some(t), _) if t.is_never() => {}
                (Some(t), _) => return Some(Some(t)),
                (None, true) => return Some(None),
                (None, false) => {}
            }
        }
        // A pack callee defined in an INCLUDED file carries no export edge (C
        // free functions never populate `@EXPORT`). It crosses the boundary
        // by the include-closure visibility goto-def uses (`pack_def_paths`):
        // a candidate is reachable iff the querying file sees its path or the
        // candidate includes the querying file — never a bare name match, so
        // a same-named function in an unrelated TU can't contaminate. A Flat
        // scope (a name-keyed pack) has no closure to gate by: every
        // candidate is reachable by rule. Those that run with the asker are
        // asked first, together, and the others only when none of these
        // declares the name (`by_program`). Candidates that disagree answer
        // with what each says, open, since which one runs is not known; a
        // prototype and its definition agree. A host language has neither
        // and skips the arm.
        let scope = idx.include_scope().map(|(p, v)| (p.to_string_lossy().into_owned(), v));
        if scope.is_none() && !idx.flat_scope() {
            return declared.then_some(None);
        }
        // A name a module's own import binds is declared under another one.
        let crate::model::file_analysis::FreeNameFiles { mut found, maybe } = match &scope {
            Some(_) => crate::model::file_analysis::FreeNameFiles {
                found: vec![(name.to_string(), idx.def_candidates(name, Acquire::Land))],
                maybe: false,
            },
            None => crate::model::file_analysis::free_name_files(idx, name, &order.pack.names),
        };
        if let Some(class) = class.filter(|c| *c != name) {
            let files = idx.def_candidates(class, Acquire::Land);
            match found.first_mut() {
                Some((_, held)) => {
                    let new = files.into_iter().filter(|f| !held.iter().any(|c| c.path == f.path)).collect::<Vec<_>>();
                    held.extend(new);
                }
                None => found.push((name.to_string(), files)),
            }
        }
        // Which files run together picks among those that share a name; an
        // import on the paths of a branch may bind each of its names.
        let (mut any, mut said) = (false, Vec::new());
        for (target, candidates) in found {
            for group in idx.by_program(candidates) {
                let mut here = false;
                for cached in group {
                    let p = cached.path.to_string_lossy();
                    // Reachability reads pinned fields (path + include_closure), so
                    // gate BEFORE rehydrating: an unreachable candidate never pays a
                    // bag decode.
                    let reachable = match &scope {
                        Some((self_str, visible)) => {
                            visible.contains(p.as_ref())
                                || cached.analysis.pack.include_closure.contains(self_str)
                        }
                        None => true,
                    };
                    if !reachable {
                        continue;
                    }
                    if !super::session::spend_consult(idx) {
                        state.refuse_consult();
                        return Some(None);
                    }
                    let full = idx.bag_present(&cached);
                    let Some(sym) = free.declared_in(&full, &target, first, |s| full.is_linkage_visible(s)) else {
                        continue;
                    };
                    here = true;
                    let (t, short) = state.noting_refusal(|state| ask(&full, sym, state));
                    match t {
                        None if short => return Some(None),
                        Some(t) if !said.contains(&t) => said.push(t),
                        _ => {}
                    }
                }
                if here {
                    any = true;
                    break;
                }
            }
        }
        if any {
            if said.len() > 1 || maybe && !said.is_empty() {
                said.push(InferredType::Unknown);
            }
            return Some(crate::model::file_analysis::join_all(&said, order));
        }
        declared.then_some(None)
    }

    /// How the first call in `gates` (each its `Expr`) that control does not
    /// come back from ends, or `None` when it comes back from all of them:
    /// no evidence about one is the top, which comes back.
    fn closed_gate(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, gates: &[WitnessAttachment]) -> Option<Ends> {
        gates.iter().find_map(|g| {
            crate::util::ghost_stats::count("effect.gate");
            let ends = self.expr_ends(bag, q, state, g, EndsAsk::Ends);
            let ends = ends.filter(|e| !e.contains(super::types::Ends::COMPLETES));
            if ends.is_some() {
                crate::util::ghost_stats::count("effect.gate_closed");
            }
            ends
        })
    }

    /// How evaluating the expression at `att` ends: what it states of itself
    /// (a local jump, a builtin), and for a call, how its callee ends. `None`
    /// is no evidence, the top.
    pub(super) fn expr_ends(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        att: &WitnessAttachment,
        ask: EndsAsk,
    ) -> Option<Ends> {
        if let WitnessAttachment::ComesOut(_) = att {
            return self.ask_ends(bag, q, state, att.clone());
        }
        match self.ends_walk(bag, q, state, att, ask) {
            EndsWalk::Ends(e) => Some(e),
            EndsWalk::Top | EndsWalk::OnlyCycle => None,
        }
    }

    /// One expression of `expr_ends`'s walk. The walk follows edges
    /// `query_rec` never frames, so it carries its own guard: a span several
    /// nodes collapse onto (a C macro expansion) edges to itself.
    fn ends_walk(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, att: &WitnessAttachment, ask: EndsAsk) -> EndsWalk {
        let key = (state.path_len, bag.id(), att.clone());
        // The query's work budget bounds the walk, as it bounds `query_rec`.
        if crate::util::query_budget::spent().is_some() {
            crate::util::ghost_stats::count("expr_ends.budget_cut");
            return EndsWalk::Top;
        }
        crate::util::query_budget::charge_work(1);
        // Met again along this walk's own edges, it adds nothing a union join
        // does not hold: the least fixed point's bottom. Met again through a
        // callee's chase it is walked again: the callable on the path is
        // where that cycle is cut, and what the cut assumes is recorded.
        if !state.ends_path.insert(key.clone()) {
            return EndsWalk::OnlyCycle;
        }
        let walked = crate::util::stack::with_stack_headroom(|| self.ends_walk_body(bag, q, state, att, ask));
        state.ends_path.remove(&key);
        walked
    }

    fn ends_walk_body(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, att: &WitnessAttachment, ask: EndsAsk) -> EndsWalk {
        let mut stated: Option<Ends> = None;
        let mut join = |e: Ends| stated = Some(stated.map_or(e, |s| s | e));
        let mut cycled = false;
        for w in bag.iter_attachment(att) {
            match &w.payload {
                WitnessPayload::Effect(Effect::Ends(e)) => join(*e),
                WitnessPayload::Invoke { callee, receiver, .. } => {
                    match self.invoke_ends(bag, q, state, w.span.start, callee, receiver.as_ref(), ask) {
                        Some(e) => join(e),
                        None => return EndsWalk::Top,
                    }
                }
                // A call reached through its ref (`Expr(call) → Expression`).
                // Value flow (`Expr → Expr`) is not how an expression ends:
                // the calls a statement runs are named where it is minted
                // (gates, guard exits).
                WitnessPayload::Edge(t @ WitnessAttachment::Expression(_)) => {
                    match self.ends_walk(bag, q, state, t, ask) {
                        EndsWalk::Ends(e) => join(e),
                        EndsWalk::OnlyCycle => cycled = true,
                        EndsWalk::Top => return EndsWalk::Top,
                    }
                }
                _ => {}
            }
        }
        match stated {
            Some(e) => EndsWalk::Ends(e),
            None if cycled => EndsWalk::OnlyCycle,
            None => EndsWalk::Top,
        }
    }

    /// How a call to `callee` ends: its definition's answer, joined over
    /// every definition the call may run. A callee the call cannot pin to
    /// the definitions it runs is an open set, so the top.
    #[allow(clippy::too_many_arguments)]
    fn invoke_ends(
        &self,
        bag: &WitnessBag,
        q: &ReducerQuery,
        state: &mut QueryState,
        site: Point,
        callee: &Callee,
        receiver: Option<&WitnessAttachment>,
        want: EndsAsk,
    ) -> Option<Ends> {
        let looked_up = |named| Called::looked_up(bag, q.context, named);
        let ask = |state: &mut QueryState, called: &Called| self.ask_defined_ends(bag, q, state, called, want);
        match callee {
            Callee::Function { name, local, member_of, .. } => {
                // A class member the eliding body names hides every free
                // function of the name, as it does for the value.
                if let Some(class) = member_of {
                    let ends = looked_up(WitnessAttachment::returns_of(class.clone(), name.clone())).ends()?;
                    if let Some(e) = self.ask_ends(bag, q, state, ends) {
                        return Some(e);
                    }
                }
                match local {
                    Some(sid) => ask(state, &looked_up(WitnessAttachment::Symbol(*sid))),
                    // One defined elsewhere answers from the index's resident
                    // table, never by chasing that file's bag: a name no
                    // indexed callable is known not to come back from passes
                    // unresolved. One whose answer runs through its own
                    // callees elsewhere is the top until the whole-program
                    // engine carries it (`TODO(effect-wrappers)`).
                    // An exported name is the exporting package's own: a
                    // sibling of the name another package of that file holds
                    // is not what the import runs. An exporter whose package
                    // declares no callable of the name re-exports one, which
                    // the exporters that declare it answer for.
                    None => self.exported_ends(bag, q.context?, name),
                }
            }
            // A class the call names runs that class's resolution of the
            // name, whatever subclasses exist.
            Callee::Method { name, lookup: Lookup::Named(class), .. } => self.resolved_member_ends(bag, q, state, class, name, want),
            Callee::Method { lookup: Lookup::Next { .. }, .. } => None,
            Callee::Method { name, lookup: Lookup::Super { writer }, .. } => {
                let ctx = q.context?;
                let parents = crate::model::file_analysis::parents_of(
                    writer,
                    ctx.package_parents,
                    ctx.index.lookup(),
                    ctx.rails,
                );
                // The first parent in MRO order that defines it is the one
                // Perl runs. Only a parent this file shows lacks it is passed
                // over: any other may define it, and then its answer, even
                // none, is the call's.
                let p = parents.into_iter().find(|p| !file_shows_absent(bag, ctx, p, name))?;
                ask(state, &looked_up(WitnessAttachment::returns_of(p, name.clone())))
            }
            // A receiver may be any subclass of its class, so the call runs
            // that class's resolution or any descendant's override: all of
            // them join. A name nothing known may fail to come back from
            // passes without resolving the receiver.
            Callee::Method { name, lookup: Lookup::Receiver, .. } => {
                // Which callee a dispatched call runs is read off its
                // receiver's value, and a receiver held in a variable may
                // itself be handed to calls this one's answer feeds: asked inside every read, the
                // variables close cycles through each other. So such a call
                // may write what it is handed.
                // TODO(dispatched-arg-writes): solve each call site's callee
                // once, in the system, and read whether it writes its
                // arguments off that (callee summaries, `Effect::OnParam`).
                // A receiver spelled as a constant (`A->m`, `__PACKAGE__->m`)
                // reads no variable, so it is resolved.
                let constant = |r: &WitnessAttachment| {
                    let mut ws = bag.iter_attachment(r).peekable();
                    ws.peek().is_some() && ws.all(|w| matches!(w.payload, WitnessPayload::InferredType(_)))
                };
                if want == EndsAsk::ArgWrites && !receiver.is_some_and(constant) {
                    return None;
                }
                // Asked how it ends, a name every known callable of comes
                // back from keeps the arm the top keeps, unresolved.
                if want == EndsAsk::Ends && !self.name_may_not_complete(bag, q, state, name) {
                    return None;
                }
                let t = self.operand(bag, q, state, site, receiver?)?.handed_on();
                self.receiver_ends(bag, q, state, name, &t, want)
            }
            // A constructor's effect and a code reference's target are not
            // pinned by the call.
            // A bare call runs the sub its package has the name from.
            Callee::Bare { package, name } => {
                let ctx = q.context?;
                let idx = ctx.index.lookup()?;
                let ends = match ctx.declarer_of(package, name) {
                    Some((owner, remote)) => ends_elsewhere(ctx, &looked_up(WitnessAttachment::returns_of(owner, remote)))?,
                    None => return self.exported_ends(bag, ctx, name),
                };
                match ends {
                    crate::model::file_analysis::MemberEnds::Declared(e) => Some(e),
                    _ => idx.callable_ends(name),
                }
            }
            // A qualified call runs the package's own sub: no MRO.
            Callee::Package { package, name, .. } => {
                let called = looked_up(WitnessAttachment::returns_of(package.clone(), name.clone()));
                let att = called.ends()?;
                let WitnessAttachment::Member { space, .. } = &att else { unreachable!("effects_of is a member") };
                if bag.iter_attachment(&att).next().is_some() || defines_member_here(bag, package, *space, name) {
                    return ask(state, &called);
                }
                let ctx = q.context?;
                let (owner, remote) = package_sub(bag, ctx, package, name)?;
                match ends_elsewhere(ctx, &looked_up(WitnessAttachment::returns_of(owner, remote)))? {
                    crate::model::file_analysis::MemberEnds::Declared(e) => Some(e),
                    _ => None,
                }
            }
            // TODO(overload-ends): what an overload's body never comes back
            // from, or writes, is not read off the operator that runs it.
            // Rule: the operator ends as the method it runs does. Owner: the
            // callee-summary layer.
            Callee::Construct { .. } | Callee::Value(_) | Callee::Held { .. } | Callee::Runs(_) | Callee::Code(_) | Callee::Overload { .. } => None,
        }
    }

    /// How the free name `name` ends by the modules that export it, else by
    /// every callable of the name.
    fn exported_ends(&self, bag: &WitnessBag, ctx: &BagContext, name: &str) -> Option<Ends> {
        let idx = ctx.index.lookup()?;
        let mut declared: Option<Ends> = None;
        for module in idx.find_exporters(name) {
            let sub = Called::looked_up(bag, Some(ctx), WitnessAttachment::returns_of(module, name));
            if let crate::model::file_analysis::MemberEnds::Declared(e) = ends_elsewhere(ctx, &sub)? {
                declared = Some(declared.map_or(e, |d| d | e));
            }
        }
        declared.or_else(|| idx.callable_ends(name))
    }

    /// Whether some callable named `name` is known that may not come back:
    /// one another file defines (the index's resident rows) or one of this
    /// file. Only skips work; a name it misses answers the top.
    fn name_may_not_complete(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, name: &str) -> bool {
        let Some(ctx) = q.context else { return false };
        if ctx.index.lookup().is_some_and(|idx| idx.callable_never_completes(name)) {
            return true;
        }
        if bag.names_that_come_back(ctx.symbols, &ctx.index).contains(name) {
            return false;
        }
        let key = (FanOut::Ends { bag: bag.id(), name: name.to_string() }, None, ArgCount::NoCall, None);
        let ends = state.fan_out_node(None, key, None, None, None, None, |state, _| {
            let stays = ctx
                .symbols
                .callables_named(name)
                .filter_map(|s| self.ask_ends(bag, q, state, WitnessAttachment::SymbolEffects(s.id)))
                .find(|e| !e.completes());
            Some(ReducedValue::Effects(stays.unwrap_or(Ends::COMPLETES)))
        });
        // Asked again from within one of those callables, the name is still
        // open: the call resolves its own.
        !matches!(ends, Some(ReducedValue::Effects(e)) if e.completes())
    }

    /// How a call ends whose receiver holds `t`: joined over every class
    /// an arm may be, its descendants among them where the arm is not of
    /// exactly one, each by its own resolution of `name`. An arm that names
    /// no class is an open set.
    fn receiver_ends(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, name: &str, t: &InferredType, want: EndsAsk) -> Option<Ends> {
        let ctx = q.context?;
        // The classes a receiver held by name may be are its system's to
        // say: the call may end any way.
        if holds_solver_name(t) {
            state.assume_open_cuts();
            return None;
        }
        let mut out: Option<Ends> = None;
        for arm in t.top_where_unsolved(class_order(q)).receiver_arms() {
            let class = arm.dispatch_class(ctx)?;
            let family = match arm.object_of().is_some_and(|of| of.exact) {
                true => vec![class.to_string()],
                false if may_run_unseen_version(bag, ctx, &class, name) => return None,
                false => class_family(ctx, &class)?,
            };
            for d in &family {
                let e = self.resolved_member_ends(bag, q, state, d, name, want)?;
                out = Some(out.map_or(e, |o| o | e));
            }
        }
        out
    }

    /// How `class`'s resolution of `name` ends: the first class up its
    /// MRO that defines it answers. Not found, or past a class whose
    /// parents are set at run time or that nothing here or indexed holds,
    /// it is the top (`AUTOLOAD` included).
    fn resolved_member_ends(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, class: &str, name: &str, want: EndsAsk) -> Option<Ends> {
        const MRO_CAP: usize = 64;
        let ctx = q.context?;
        Called::looked_up(bag, q.context, WitnessAttachment::returns_of(class, name)).ends()?;
        let mut seen: Vec<(String, String)> = Vec::new();
        let mut stack: Vec<(String, String)> = vec![(class.to_string(), name.to_string())];
        while let Some((k, name)) = stack.pop() {
            let name = name.as_str();
            if seen.iter().any(|(c, n)| *c == k && n == name) {
                continue;
            }
            if seen.len() >= MRO_CAP {
                return None;
            }
            seen.push((k.clone(), name.to_string()));
            let returns = WitnessAttachment::returns_of(k.clone(), name);
            let rung = Called::unwrapped(returns.clone());
            let space = crate::model::file_analysis::NamespaceId::CALLABLES;
            if bag.iter_attachment(&WitnessAttachment::effects_of(k.clone(), name)).next().is_some() || defines_member_here(bag, &k, space, name) {
                return self.ask_defined_ends(bag, q, state, &rung, want);
            }
            let local = !ctx.package_parents.declared_parents(&k).is_empty();
            match ends_elsewhere(ctx, &rung) {
                Some(crate::model::file_analysis::MemberEnds::Declared(e)) => return Some(e),
                Some(crate::model::file_analysis::MemberEnds::Absent) => {}
                Some(crate::model::file_analysis::MemberEnds::Unknown) | None if !local => return None,
                _ => {}
            }
            if let Some(sub) = imported_callable(ctx, &returns) {
                Called::looked_up(bag, q.context, sub.clone()).ends()?;
                let WitnessAttachment::Member { owner, name, .. } = sub else { unreachable!("an imported callable is a member") };
                stack = vec![(owner, name)];
                continue;
            }
            let dynamic = ctx.package_parents.has_dynamic_parents(&k)
                || ctx.index.lookup().is_some_and(|idx| idx.def_candidates(&k, Acquire::Land).iter().any(|c| c.analysis.has_dynamic_parents(&k)));
            if dynamic {
                return None;
            }
            let in_parent: fn(&WitnessAttachment, String) -> WitnessAttachment = |att, p| match att {
                WitnessAttachment::Member { name, .. } => WitnessAttachment::returns_of(p, name.clone()),
                _ => unreachable!("a callable's return is a member"),
            };
            let parents = looked_in_past(bag, ctx, in_parent, &k, &returns);
            // Depth first, left to right: Perl's default MRO.
            stack.extend(parents.into_iter().rev().map(|p| (p, name.to_string())));
        }
        None
    }

    /// The effect lane's answer on `att`. A callable on the path answers
    /// no way of ending (the cycle cut, `query_rec`); a depth cap answers
    /// nothing, the top.
    fn ask_ends(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, att: WitnessAttachment) -> Option<Ends> {
        let sub_q = q.derive(&att)
            .uncalled()
            .uncounted();
        self.query_rec(bag, &sub_q, state).ends()
    }

    /// `ask_ends` for a callable this file defines. Asked whether it writes
    /// its arguments, a definition stating nothing about how it ends (a
    /// framework's accessor, a forward declaration) writes none: a write
    /// is stated by the body that makes it, as the index's rows read a
    /// definition elsewhere (`local_ends`).
    fn ask_defined_ends(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, called: &Called, want: EndsAsk) -> Option<Ends> {
        let att = called.ends()?;
        // A body this file holds says whether it writes its arguments, and
        // that is all an `ArgWrites` ask reads: its other ends are not
        // worked out (in a recursive class every call's ends walk the cycle).
        match (want, &att) {
            (EndsAsk::ArgWrites, att) => match arg_writes_stated(bag, att) {
                Some(true) => return Some(Ends::all()),
                Some(false) => return Some(Ends::all() - Ends::WRITES_ARGS),
                None => {}
            },
            (EndsAsk::Ends, _) => {}
        }
        self.ask_ends(bag, q, state, att)
    }

    /// Scope-chain variable lookup with an explicit visited set.
    /// `query_variable_type` is the public entry; this is the inner loop,
    /// factored out so callers already inside a `query_rec` recursion
    /// (currently `materialize` for `Edge(Variable)`) can thread their
    /// cycle guard through, closing mutual `$a → $b → $a` edge cycles.
    pub(super) fn query_variable_with_visited(
        &self,
        bag: &WitnessBag,
        ctx: &BagContext,
        var: &str,
        scope: ScopeId,
        point: ReadPoint,
        from: Option<&ReducerQuery>,
        state: &mut QueryState,
    ) -> Option<InferredType> {
        let Some(binding) = variable_binding_scope(bag, ctx.scopes, var, scope, point) else {
            return None;
        };
        let att = WitnessAttachment::Variable { name: var.to_string(), scope: binding };
        let q = {
            // Threaded from the chasing query so a deferred
            // `ReturnExpr::ReceiverOr` on the variable (a statement-
            // position `bless $obj, $class`) substitutes the CALL
            // SITE's class — the hop that makes an inherited
            // `$class->new; ...; return $object` ctor type to the
            // subclass it was called on.
            asked_from(from, &att, ctx).at(Some(point))
        };
        self.query_rec(bag, &q, state).handed_on()
    }
}

/// A variable's question, asked from inside the chase of `from`: the
/// enclosing call's receiver still binds `$self` there and its arguments
/// still answer a parameter read, so both are handed down; the variable's
/// own point and arity are its own.
fn asked_from<'q>(
    from: Option<&ReducerQuery<'q>>,
    att: &'q WitnessAttachment,
    ctx: &'q BagContext<'q>,
) -> ReducerQuery<'q> {
    let q = match from {
        Some(from) => from.derive(att).uncounted().whole_as(from),
        None => ReducerQuery::new(att, None),
    };
    q.with_context(Some(ctx))
}

impl ReducerRegistry {
    /// What the variable `place` holds at `point`.
    pub(super) fn query_variable_place(
        &self,
        bag: &WitnessBag,
        ctx: &BagContext,
        place: &crate::model::file_analysis::Place,
        point: Option<ReadPoint>,
        from: Option<&ReducerQuery>,
        state: &mut QueryState,
    ) -> Option<InferredType> {
        self.query_variable_part(bag, ctx, place, point, from, Reads::Whole, state)
    }

    /// `query_variable_place` for a reader that reads `reads` of it, where
    /// `from` asks for no part itself.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn query_variable_part(
        &self,
        bag: &WitnessBag,
        ctx: &BagContext,
        place: &crate::model::file_analysis::Place,
        point: Option<ReadPoint>,
        from: Option<&ReducerQuery>,
        reads: Reads,
        state: &mut QueryState,
    ) -> Option<InferredType> {
        let att = WitnessAttachment::Place(Box::new(place.clone()));
        let q = {
            // Threaded so a deferred `ReturnExpr::ReceiverOr` on the
            // variable (a statement-position `bless $obj, $class`)
            // substitutes the CALL SITE's class.
            asked_from(from, &att, ctx).at(point)
        };
        let asked = if from.is_some() { q.part().clone() } else { reads.part() };
        let part = bag.part_met(&att, &bag.part_named(&att, &asked), point);
        let q = q.for_part(part);
        self.query_rec(bag, &q, state).handed_on()
    }

    /// `held`, joined with what every `MayBe` on the place standing at the
    /// query point may leave it holding. One that holds no type leaves the
    /// place untyped, as an untyped arm leaves a join.
    fn join_may_be(&self, bag: &WitnessBag, q: &ReducerQuery, held: Option<InferredType>, state: &mut QueryState) -> Option<InferredType> {
        // A hoisted body's own reads leave out what it writes.
        let inside = |w: &&Witness| match (&w.payload, q.point()) {
            (WitnessPayload::MayBe(WitnessAttachment::Join { of, .. }), Some(p)) => of.start <= p.at && p.at < of.end,
            _ => false,
        };
        let mut may = bag.may_be_at(q.attachment, q.part(), q.point()).into_iter().filter(|w| !inside(w)).peekable();
        if may.peek().is_none() {
            return held;
        }
        // One join of all of them: each may hold the whole value again.
        let mut all = vec![held?];
        for w in may {
            let WitnessPayload::MayBe(target) = &w.payload else { continue };
            let sub_q = q.derive(target).whole_as(q).at(None).with_args(super::reducers::CallArgs::default());
            let also = self.query_rec(bag, &sub_q, state).handed_on();
            // What a body may leave that nothing names is the top, as any
            // arm that answers nothing.
            all.push(also.unwrap_or(InferredType::Unknown));
        }
        crate::model::file_analysis::join_all(&all, super::reducers::class_order(q))
    }
}

/// Where a member access on the one value `t` looks, first to last, and
/// what a member found there runs on (`Value::dispatch_ladder`).
fn looks_in(q: &ReducerQuery, t: &InferredType) -> Vec<DispatchTarget> {
    match q.context {
        Some(ctx) => t.dispatch_ladder(ctx),
        None => t.class_name().map(|class| DispatchTarget { class: class.to_string(), receiver: t.clone() }).into_iter().collect(),
    }
}

/// The versions of a method an object of a class or any below it may run.
enum Versions {
    /// The class's own, on the object as it is.
    One,
    /// Each on the objects that run it, the class's own first.
    Each(Vec<Asked>),
    /// The classes below are past counting (`class_family`).
    TooMany,
}

/// A version of a method: the object it is asked `on`, and the `object` its
/// own is where it returns that, one of any class that runs the version.
/// `None` is the call's receiver as it came.
struct Asked {
    on: Option<ObjectOf>,
    object: Option<ObjectOf>,
}

/// The object `recv` where it turns out to be `of` that class, `recv` itself
/// where that is `None`. It is the same object whichever class it is of: what
/// is known of its inside goes along.
fn object_as(recv: &InferredType, of: Option<ObjectOf>) -> InferredType {
    match (of.map(InferredType::ClassName), recv.defined_part().and_then(|t| t.inside())) {
        (None, _) => recv.clone(),
        (Some(on), Some(inside)) => InferredType::object_with(on, inside.clone()),
        (Some(on), None) => on,
    }
}

/// The versions of `names` an object of `class` or any below it may run: a
/// method, or every one an operator looks for.
/// Few classes are asked one by one, each on an object of exactly it, one
/// that inherits its version too: what a body calls on itself is then that
/// class's alone, where under `C or a child` each such call asks every
/// version again, and in classes whose methods all call each other that never
/// thins out. Past `ONE_BY_ONE` each version is asked once, for all who run
/// it, which may answer more and never less (`docs/adr/exact-classes.md`).
fn versions_below(bag: &WitnessBag, ctx: &BagContext, class: &str, names: &[String]) -> Versions {
    const ONE_BY_ONE: usize = 8;
    let Some(family) = class_family(ctx, class) else { return Versions::TooMany };
    let idx = ctx.index.lookup();
    let parents = |c: &str| crate::model::file_analysis::real_parents_of(c, ctx.package_parents, idx);
    // A parent outside the family may be where a class gets it from.
    let own = |c: &String| {
        let defines = |name: &String| {
            defines_member_here(bag, c, crate::model::file_analysis::NamespaceId::CALLABLES, name)
                || idx.is_some_and(|idx| crate::model::file_analysis::declared_in_package(idx, c, name).is_some())
                || wraps_method(ctx, c, name, 1)
        };
        names.iter().any(defines) || parents(c).iter().any(|p| !family.contains(p))
    };
    let versions: Vec<&String> = std::iter::once(&family[0]).chain(family[1..].iter().filter(|c| own(c))).collect();
    // No object is of an interface itself, only of a class below it, which
    // need not be one the family holds: a test double's is made as it runs.
    let is_interface = |class: &str| {
        ctx.package_parents.is_interface(class)
            || idx.is_some_and(|idx| idx.def_candidates(class, Acquire::Land).iter().any(|c| c.analysis.declares_class_with(class, SymbolFlags::INTERFACE)))
    };
    let of = |class: &str, exact: bool| {
        let exact = exact && !is_interface(class);
        (exact || class != family[0]).then(|| ObjectOf { class: class.to_string(), exact, supposed: false })
    };
    if (2..=ONE_BY_ONE).contains(&family.len()) {
        let asked = family.iter().map(|c| {
            let mut line = std::iter::successors(Some(c.clone()), |c| parents(c).into_iter().next());
            // The class whose version it is; classes that name each other as
            // parents have no such line, and the first stands for all.
            let runs = line.by_ref().take(family.len()).find(|c| versions.contains(&c)).unwrap_or_else(|| family[0].clone());
            Asked { on: of(c, true), object: of(&runs, runs == *c) }
        });
        return Versions::Each(asked.collect());
    }
    if versions.len() == 1 {
        return Versions::One;
    }
    let asked = versions.iter().map(|c| {
        let on = of(c, children_of(ctx, c).iter().all(|k| versions.contains(&k)));
        Asked { object: on.clone(), on }
    });
    Versions::Each(asked.collect())
}

/// Whether `class` has the overload method `name`, its own or inherited.
fn class_overloads(bag: &WitnessBag, ctx: &BagContext, class: &str, name: &str) -> bool {
    defined_up_from(bag, ctx, on_class, &WitnessAttachment::returns_of(class.to_string(), name.to_string()))
}

/// The first of `steps` that `class` has.
fn overload_step<'s, 'a>(bag: &WitnessBag, ctx: &BagContext, class: &str, steps: &'s [crate::model::conventions::OverloadStep<'a>]) -> Option<&'s crate::model::conventions::OverloadStep<'a>> {
    let has = |name: String| class_overloads(bag, ctx, class, &name);
    steps.iter().find(|s| has(s.method()) && (s.beside().next().is_none() || s.beside().any(has)))
}

/// How `called` ends as the index's rows say, which hold each definition as
/// declared; `None` for a wrapped one, and with no index. One the file that
/// asks may run without may end any way.
fn ends_elsewhere(ctx: &BagContext, called: &Called) -> Option<crate::model::file_analysis::MemberEnds> {
    use crate::model::file_analysis::MemberEnds;
    let WitnessAttachment::Member { owner, name, .. } = called.ends()? else { return None };
    let idx = ctx.index.lookup()?;
    Some(match idx.member_ends(&owner, &name) {
        MemberEnds::Declared(ends) if ends != Ends::all() && !crate::model::file_analysis::surely_declared(idx, &ctx.pack.names, ctx.asked_in, &owner, &name, crate::model::file_analysis::Unseen::MayRun) => {
            MemberEnds::Declared(Ends::all())
        }
        ends => ends,
    })
}

/// The class and method `att` answers for, where something runs in its place:
/// a method the class has, or a sub of this file, which a call by its name
/// reaches the same way.
pub(super) fn runs_wrapped(bag: &WitnessBag, ctx: Option<&BagContext>, att: &WitnessAttachment) -> Option<(String, String)> {
    let ctx = ctx?;
    let (class, name) = match att {
        WitnessAttachment::Member { owner, name, aspect: MemberAspect::Returns, .. } => (owner.as_str(), name.as_str()),
        WitnessAttachment::Symbol(sid) => {
            let sub = ctx.symbols.get(sid.0 as usize)?;
            (sub.package.as_deref()?, sub.name.as_str())
        }
        _ => return None,
    };
    is_wrapped(bag, ctx, class, name).then(|| (class.to_string(), name.to_string()))
}

/// Whether a call of `name` on an object of `class` runs a wrapper first.
pub(crate) fn is_wrapped(bag: &WitnessBag, ctx: &BagContext, class: &str, name: &str) -> bool {
    !wrappers_of(bag, ctx, class, name).is_empty()
}

/// Whether `package` itself has an `nth` callable that runs in the place of
/// its method `name`.
fn wraps_method(ctx: &BagContext, package: &str, name: &str, nth: u32) -> bool {
    let wrapper = crate::model::conventions::wrapper_name(name, nth);
    ctx.symbols.callables_in(&wrapper, Some(package)).next().is_some()
        || ctx.index.lookup().is_some_and(|idx| crate::model::file_analysis::declared_in_package(idx, package, &wrapper).is_some())
}

/// The callables that run in the place of method `name` when an object of
/// `class` is asked it, outermost first: each as the package that says it
/// and which of that package's it is. A class's own are outside those of the
/// roles it composes, which are outside the method the class or a role
/// declares, or else what its parents run.
// TODO(wrapper-order): a class that writes `around` above its `with` runs
// the role's outside its own. The order is the source's; a role is taken to
// be composed first, as the manuals write it. Rule: a class's wrappers and its
// roles' nest in the order their statements run.
fn wrappers_of(bag: &WitnessBag, ctx: &BagContext, class: &str, name: &str) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    // Most names are wrapped nowhere, and answer here.
    let first = crate::model::conventions::wrapper_name(name, 1);
    if ctx.symbols.callables_named(&first).next().is_none() && !ctx.index.lookup().is_some_and(|idx| idx.callable_declared(&first)) {
        return out;
    }
    const MRO_CAP: usize = 64;
    let own = |package: &str, out: &mut Vec<(String, u32)>| {
        let last = (1..).take_while(|&nth| wraps_method(ctx, package, name, nth)).last().unwrap_or(0);
        out.extend((1..=last).rev().map(|nth| (package.to_string(), nth)));
    };
    let is_role = |package: &str| {
        ctx.package_parents.is_role(package)
            || ctx.index.lookup().is_some_and(|idx| idx.def_candidates(package, Acquire::Land).iter().any(|c| c.analysis.is_role_package(package)))
    };
    let parents = |c: &str| crate::model::file_analysis::real_parents_of(c, ctx.package_parents, ctx.index.lookup());
    let defines = |c: &str| {
        defines_member_here(bag, c, crate::model::file_analysis::NamespaceId::CALLABLES, name)
            || ctx.index.lookup().is_some_and(|idx| crate::model::file_analysis::declared_in_package(idx, c, name).is_some())
    };
    let mut seen: Vec<String> = Vec::new();
    let mut line = vec![class.to_string()];
    // Depth first, left to right: Perl's default MRO.
    while let Some(c) = line.pop() {
        if seen.contains(&c) {
            continue;
        }
        if seen.len() >= MRO_CAP {
            break;
        }
        own(&c, &mut out);
        seen.push(c.clone());
        // Every role under `c`, one composed by another included, the one
        // applied last first.
        let (mut roles, classes): (Vec<String>, Vec<String>) = parents(&c).into_iter().partition(|p| is_role(p));
        // An imported sub hides the parents' as the class's own does; what
        // wraps it where it comes from is asked with it.
        let mut defined = defines(&c) || imported_callable(ctx, &WitnessAttachment::returns_of(c.clone(), name)).is_some();
        while let Some(role) = roles.pop() {
            if seen.contains(&role) || seen.len() >= MRO_CAP {
                continue;
            }
            own(&role, &mut out);
            defined |= defines(&role);
            roles.extend(parents(&role));
            seen.push(role);
        }
        if defined {
            break;
        }
        line.extend(classes.into_iter().rev());
    }
    out
}

/// The classes the file or the index knows right below `class`.
fn children_of(ctx: &BagContext, class: &str) -> Vec<String> {
    let mut children = ctx.package_parents.local_children(class).to_vec();
    if let Some(idx) = ctx.index.lookup() {
        children.extend(idx.direct_children_of(class));
    }
    children
}

/// `model/file_analysis/openness.rs::may_run_unseen_version`, as the asker
/// sees the classes.
fn may_run_unseen_version(bag: &WitnessBag, ctx: &BagContext, class: &str, name: &str) -> bool {
    ctx.index.lookup().is_some_and(|idx| {
        crate::model::file_analysis::may_run_unseen_version(class, name, ctx.package_parents, idx, |c| {
            defines_member_here(bag, c, crate::model::file_analysis::NamespaceId::CALLABLES, name)
        })
    })
}

/// `class` and every class the file or the index knows below it, `class`
/// first; `None` past `FAMILY_CAP` classes. A method called on an object
/// of `class` may run any of theirs.
fn class_family(ctx: &BagContext, class: &str) -> Option<Vec<String>> {
    const FAMILY_CAP: usize = 64;
    let mut family: Vec<String> = vec![class.to_string()];
    let mut i = 0;
    while i < family.len() {
        if family.len() > FAMILY_CAP {
            return None;
        }
        let current = family[i].clone();
        for c in children_of(ctx, &current) {
            if !family.contains(&c) {
                family.push(c);
            }
        }
        i += 1;
    }
    Some(family)
}

/// Does this bag define callable `name` on `owner` itself? Any fact on the
/// member's `Returns` attachment says so, except an edge to the same member
/// one class up, which is how an inherited one is reached, and the class's
/// part of a constructor that is not its own (`WitnessPayload::Constructs`).
fn defines_member_here(bag: &WitnessBag, owner: &str, space: crate::model::file_analysis::NamespaceId, name: &str) -> bool {
    let returns = WitnessAttachment::Member { owner: owner.to_string(), space, name: name.to_string(), aspect: MemberAspect::Returns };
    bag.iter_attachment(&returns).any(|w| {
        !matches!(&w.payload, WitnessPayload::Edge(WitnessAttachment::Member { name: n, .. }) if n == name) && !matches!(w.payload, WitnessPayload::Constructs(_))
    })
}

/// Whether the latest write before `q`'s point left its place bound to
/// nothing (`WitnessPayload::Unbind`, pushed after its write's `Reset`).
fn unbound_at(bag: &WitnessBag, q: &ReducerQuery) -> bool {
    let Some(point) = q.point() else { return false };
    bag.unbound_at(q.attachment, point)
}

/// Whether `att` states of itself an effect that never completes.
fn stated_never_completes(bag: &WitnessBag, att: &WitnessAttachment) -> bool {
    let mut stated: Option<super::types::Ends> = None;
    for w in bag.iter_attachment(att) {
        if let WitnessPayload::Effect(super::types::Effect::Ends(e)) = &w.payload {
            stated = Some(stated.map_or(*e, |s| s | *e));
        }
    }
    stated.is_some_and(|e| !e.completes())
}

/// Whether this file shows that neither `class` nor any ancestor of it
/// defines callable `name`: each is a package the file declares, and none
/// states anything of the member.
fn file_shows_absent(bag: &WitnessBag, ctx: &BagContext, class: &str, name: &str) -> bool {
    let declared = |c: &str| {
        ctx.symbols.types_named(c).next().is_some()
    };
    let defines = |c: &str| {
        defines_member_here(bag, c, crate::model::file_analysis::NamespaceId::CALLABLES, name)
            || bag.iter_attachment(&WitnessAttachment::effects_of(c, name)).next().is_some()
    };
    let mut seen: Vec<String> = Vec::new();
    let mut todo = vec![class.to_string()];
    while let Some(c) = todo.pop() {
        if seen.contains(&c) {
            continue;
        }
        if !declared(&c) || defines(&c) || seen.len() >= 20 {
            return false;
        }
        todo.extend(crate::model::file_analysis::parents_of(
            &c,
            ctx.package_parents,
            ctx.index.lookup(),
            ctx.rails,
        ));
        seen.push(c);
    }
    true
}

/// Whether the class whose return `att` asks for defines the callable, in
/// this file or any other that declares the class.
fn class_defines(bag: &WitnessBag, ctx: &BagContext, att: &WitnessAttachment) -> bool {
    let WitnessAttachment::Member { owner, space, name, aspect: MemberAspect::Returns } = att else { return false };
    defines_member_here(bag, owner, *space, name)
        || ctx.index.answering().is_some_and(|idx| crate::model::file_analysis::declared_in_package(idx, owner, name).is_some())
}

/// The sub `package::name` runs, by the package that declares it and its name
/// there: the package's own, never a parent's, else the one a `use` brings
/// it. `None` where the package has none.
pub(super) fn package_sub(bag: &WitnessBag, ctx: &BagContext, package: &str, name: &str) -> Option<(String, String)> {
    let own = || Some((package.to_string(), name.to_string()));
    if defines_member_here(bag, package, crate::model::file_analysis::NamespaceId::CALLABLES, name) {
        return own();
    }
    let idx = ctx.index.lookup()?;
    if let Some(file) = ctx.whose(package) {
        if crate::model::file_analysis::Declarers::program_declares(idx, file, package, name) {
            return own();
        }
    }
    // Another script's `main` is no package of this one's.
    let told_apart = package != crate::model::conventions::PERL_ROOT_PACKAGE || idx.is_scoped();
    if told_apart && crate::model::file_analysis::declared_in_package(idx, package, name).is_some() {
        return own();
    }
    ctx.declarer_of(package, name)
}

/// What a call of Perl's own `builtin` gives where the `use` that lists it
/// brings no sub `module::name` (`use overload 'int' => …` names an operator).
fn perls_own_value(ctx: &BagContext, module: &str, name: &str, builtin: &str, demand: Option<super::CallDemand>) -> Option<crate::model::builtins::HeldKind> {
    if crate::model::file_analysis::module_has_callable(ctx.index.lookup()?, module, name) != Some(false) {
        return None;
    }
    crate::model::builtins::builtin_gives(builtin, demand == Some(super::CallDemand::Scalar))
}

/// The return of the sub the class `att` asks has by importing it, where the
/// class defines none itself.
fn imported_callable(ctx: &BagContext, att: &WitnessAttachment) -> Option<WitnessAttachment> {
    let WitnessAttachment::Member { owner, space, name, aspect: MemberAspect::Returns } = att else { return None };
    let found = crate::model::file_analysis::import_run_as_method(ctx.imports, ctx.package_parents, owner, name, ctx.index.answering()?)?;
    Some(WitnessAttachment::Member { owner: found.module, space: *space, name: found.remote, aspect: MemberAspect::Returns })
}

/// The return `att` asks of a class, asked of `class`.
fn on_class(att: &WitnessAttachment, class: String) -> WitnessAttachment {
    match att {
        WitnessAttachment::Member { space, name, aspect, .. } => WitnessAttachment::Member { owner: class, space: *space, name: name.clone(), aspect: *aspect },
        att => att.clone(),
    }
}

/// The classes the member `att` of `owner` is asked of where `owner` does not
/// answer: each parent, or, below a class that forwards (php's `@mixin`), the
/// first inherited class that declares the member, and past all of them what
/// they forward to (`Line`). A parent asked for a member it lacks would look
/// in what it forwards to itself, ahead of the next parent.
fn looked_in_past(
    bag: &WitnessBag,
    ctx: &BagContext,
    rekey: fn(&WitnessAttachment, String) -> WitnessAttachment,
    owner: &str,
    att: &WitnessAttachment,
) -> Vec<String> {
    let idx = ctx.index.lookup();
    let parents = crate::model::file_analysis::parents_of(owner, ctx.package_parents, idx, ctx.rails);
    let line = crate::model::file_analysis::line_above(owner, ctx.package_parents, idx);
    if line.forwards.is_empty() {
        return parents;
    }
    let declares = |class: &str| {
        let att = rekey(att, class.to_string());
        let WitnessAttachment::Member { space, name, aspect, .. } = &att else { return false };
        bag.iter_attachment(&att).next().is_some()
            || defines_member_here(bag, class, *space, name)
            || idx.is_some_and(|idx| {
                let called = matches!(aspect, MemberAspect::Returns | MemberAspect::Beneath(_));
                idx.visible_def_candidates(class, Acquire::Land)
                    .iter()
                    .any(|c| idx.candidate_may_declare(c, name, class) && idx.symbols_present(c).declares_member(class, name, called))
            })
    };
    if let Some(first) = line.inherited.iter().find(|c| declares(c)) {
        return vec![first.clone()];
    }
    let mut out = if declares(owner) { Vec::new() } else { line.forwards };
    for p in parents {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// Whether the class whose return `att` asks for, or any class above it,
/// has the callable: defined, or imported.
fn defined_up_from(bag: &WitnessBag, ctx: &BagContext, rekey: fn(&WitnessAttachment, String) -> WitnessAttachment, att: &WitnessAttachment) -> bool {
    undefined_up_from(bag, ctx, rekey, att).is_none()
}

/// Whether the classes from the one `att` asks up come back round to `class`
/// with none of them defining the callable.
fn undefined_round(bag: &WitnessBag, ctx: &BagContext, rekey: fn(&WitnessAttachment, String) -> WitnessAttachment, class: &str, att: &WitnessAttachment) -> bool {
    undefined_up_from(bag, ctx, rekey, att).is_some_and(|walked| walked.contains(class))
}

/// The class `att` asks and every class above it, where none of them defines
/// the callable.
fn undefined_up_from(
    bag: &WitnessBag,
    ctx: &BagContext,
    rekey: fn(&WitnessAttachment, String) -> WitnessAttachment,
    att: &WitnessAttachment,
) -> Option<std::collections::HashSet<String>> {
    let mut seen = std::collections::HashSet::new();
    let mut ask = vec![att.clone()];
    while let Some(att) = ask.pop() {
        if class_defines(bag, ctx, &att) || imported_callable(ctx, &att).is_some() {
            return None;
        }
        let WitnessAttachment::Member { owner, .. } = &att else { continue };
        if !seen.insert(owner.clone()) {
            continue;
        }
        let parents = crate::model::file_analysis::parents_of(owner, ctx.package_parents, ctx.index.lookup(), ctx.rails);
        ask.extend(parents.into_iter().map(|p| rekey(&att, p)));
    }
    Some(seen)
}

/// Where an edge with no read position asks a binding from: the end of the
/// scope the binding lives in, so every fact made in that scope holds; a
/// package variable's is the file's.
fn binding_scope_end(ctx: &BagContext, binding: &crate::model::file_analysis::Binding) -> Option<Point> {
    use crate::model::file_analysis::Binding;
    let home = match binding {
        Binding::Package(..) => return ctx.scopes.first().map(|s| s.span.end),
        Binding::Lexical(sid) | Binding::Receiver(sid) => ctx.symbols.get(sid.0 as usize)?.scope,
        Binding::Arguments(callable) => *callable,
    };
    ctx.scopes.get(home.0 as usize).map(|s| s.span.end)
}

/// The binding a read of `var` from `scope` at `point` takes its value
/// from: the innermost scope on the lookup chain that holds a fact about
/// the name made at or before the point. Every fact about a variable is
/// keyed to its binding when it is pushed, so this is name resolution
/// over the scopes the name has facts in, never a merge of their facts.
pub(crate) fn variable_binding_scope(
    bag: &WitnessBag,
    scopes: &[Scope],
    var: &str,
    scope: ScopeId,
    point: ReadPoint,
) -> Option<ScopeId> {
    let held = bag.variable_scopes(var);
    if held.is_empty() {
        return None;
    }
    crate::model::file_analysis::lookup_chain(scopes, scope).scopes().find(|&sid| {
        held.contains(&sid)
            && bag
                .iter_attachment(&WitnessAttachment::Variable { name: var.to_string(), scope: sid })
                .any(|w| point.reaches(w.span.start))
    })
}

/// The bound in force at `q`'s point, the latest stated before it, with
/// where it was stated. A slot's bound holds wherever the slot is asked; a
/// local's from its declaration on, and an `Entry` one only until the next
/// write (`WitnessBag::latest_reset`).
fn bound_in_force<'b>(
    bag: &'b WitnessBag,
    q: &ReducerQuery,
) -> Option<(Point, &'b BoundType, Evidence, Extent)> {
    bound_since(bag, q, || bag.latest_reset(q.attachment, q.point()))
}

/// The bound whose value may still be there at `q`'s point: `bound_in_force`,
/// but a join retires none, since what entered a construct is among what it
/// hands on. For a test of the value against the bound, never for a cap.
fn bound_entered<'b>(
    bag: &'b WitnessBag,
    q: &ReducerQuery,
) -> Option<(Point, &'b BoundType, Evidence, Extent)> {
    bound_in_force(bag, q).or_else(|| {
        bound_since(bag, q, || {
            let joined: std::collections::HashSet<Point> = bag
                .iter_attachment(q.attachment)
                .filter(|w| matches!(w.payload, WitnessPayload::Edge(WitnessAttachment::Join { .. })))
                .map(|w| w.span.start)
                .collect();
            bag.iter_attachment(q.attachment)
                .filter(|w| matches!(w.payload, WitnessPayload::Reset))
                .map(|w| w.span.start)
                .filter(|at| q.point().is_none_or(|p| p.reaches(*at)) && !joined.contains(at))
                .max()
        })
    })
}

/// The latest bound stated before `q`'s point, an `Entry` one only where
/// `last_write` stands no later.
fn bound_since<'b>(
    bag: &'b WitnessBag,
    q: &ReducerQuery,
    last_write: impl Fn() -> Option<Point>,
) -> Option<(Point, &'b BoundType, Evidence, Extent)> {
    let mut bounds = bag.bounds_of(q.attachment).peekable();
    if bounds.peek().is_none() {
        return super::stated::runtime_bound(q);
    }
    let point = q.point();
    let mut retired: Option<Option<Point>> = None;
    let mut best: Option<(&Witness, &BoundType, Evidence, Extent)> = None;
    for w in bounds {
        // A bound under a question (a guessed invocant's) holds only where
        // the question does, as the value beside it does.
        let payload = match &w.payload {
            WitnessPayload::Where { question, then, otherwise } => {
                let verdict = match q.context {
                    Some(ctx) => question.decide(ctx),
                    None => question.undecided(),
                };
                match (verdict, otherwise) {
                    (crate::model::file_analysis::Verdict::Yes, _) => &**then,
                    (_, Some(arm)) => &**arm,
                    (_, None) => continue,
                }
            }
            p => p,
        };
        let WitnessPayload::Bound { ty, evidence, extent } = payload else {
            continue;
        };
        let stated = match extent {
            Extent::Slot => true,
            Extent::Lifetime => point.is_none_or(|p| p.reaches(w.span.start) && super::reaches(w, p.at)),
            Extent::Entry => {
                point.is_none_or(|p| p.reaches(w.span.start))
                    && retired
                        .get_or_insert_with(&last_write)
                        .is_none_or(|r| w.span.start >= r)
            }
        };
        if stated && best.is_none_or(|(b, ..)| w.span.start >= b.span.start) {
            best = Some((w, ty, *evidence, *extent));
        }
    }
    best.map(|(w, ty, evidence, extent)| (w.span.start, ty, evidence, extent))
}

thread_local! {
    static BOUNDS_UNFILLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run `f` with no bound standing in for an absent or `Unknown` value. A
/// pass that keeps every round's facts reads this way while its rounds
/// settle: a bound filled in for a value a later round finds would be a
/// fact the settled answer never states (`docs/adr/declared-bounds.md`
/// §Monotonicity). The fold memo is closed meanwhile, so no answer made
/// either way is reused the other.
pub(crate) fn with_bounds_unfilled<R>(f: impl FnOnce() -> R) -> R {
    let _unfilled = crate::util::hold::hold(&BOUNDS_UNFILLED, true);
    f()
}

fn bounds_unfilled() -> bool {
    BOUNDS_UNFILLED.with(|c| c.get())
}

/// Pick the "where am I asking from?" `Point` for a scope-chained
/// Variable query. The scope's end position works for temporal
/// narrowing; materialize doesn't have the chasing witness's span, so
/// this is a safe approximation.
fn scope_point(scopes: &[Scope], scope: ScopeId) -> tree_sitter::Point {
    scopes
        .get(scope.0 as usize)
        .map(|s| s.span.end)
        .unwrap_or(tree_sitter::Point { row: 0, column: 0 })
}

mod by_value;

#[cfg(test)]
#[path = "by_value_tests.rs"]
mod by_value_tests;

#[cfg(test)]
#[path = "consult_prefilter_tests.rs"]
mod consult_prefilter_tests;

#[cfg(test)]
#[path = "kept_answers_tests.rs"]
mod kept_answers_tests;

#[cfg(test)]
#[path = "called_on_tests.rs"]
mod called_on_tests;

#[cfg(test)]
#[path = "waiting_tests.rs"]
mod waiting_tests;

#[cfg(test)]
#[path = "own_calls_tests.rs"]
mod own_calls_tests;

#[cfg(test)]
#[path = "filed_by_cut_tests.rs"]
mod filed_by_cut_tests;

#[cfg(test)]
#[path = "cut_closure_tests.rs"]
mod cut_closure_tests;

#[cfg(test)]
#[path = "close_chain_tests.rs"]
mod close_chain_tests;

/// Which part of a pass of a loop a protocol read answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IteratedPart {
    Element,
    Key,
}

/// `t` in the one form every recursion is spelled in: read back off its
/// minimised cells, as `recursion::close_pass` reads every closed value.
fn canonical(t: &InferredType, q: &ReducerQuery) -> InferredType {
    let mut t = t.clone();
    canonical_all(std::iter::once(&mut t), class_order(q));
    t
}

/// `canonical` of each, read together: the answers of one system hold the
/// same lists, which are read once.
fn canonical_all<'t>(values: impl Iterator<Item = &'t mut InferredType>, order: &dyn crate::model::file_analysis::TypeOrder) {
    let mut values: Vec<_> = values.collect();
    if values.is_empty() {
        return;
    }
    let now = crate::model::file_analysis::close_passes(&[], &values.iter().map(|v| &**v).collect::<Vec<_>>(), &Default::default(), order);
    values.iter_mut().zip(now).filter_map(|(v, now)| Some((v, now?))).for_each(|(v, now)| **v = now);
}

/// What a frame the solver can't take answers: its body with its own name
/// read as the top. The least value lies below it (the body is monotone in
/// the name), and it is the same whichever question reached the frame first.
fn bailed(name: u32, body: ReducedValue, order: &dyn crate::model::file_analysis::TypeOrder) -> ReducedValue {
    match body {
        ReducedValue::Type(t) => {
            let top = |n: &InferredType| match n {
                InferredType::Pending { pass } if *pass == name => Some(InferredType::Unknown),
                _ => None,
            };
            ReducedValue::Type(t.rewrite_marked(NodeMark::Pass, order, &mut |_| None, &mut |n| top(n)).unwrap_or(t))
        }
        other @ (ReducedValue::Effects(_) | ReducedValue::None) => other,
    }
}

/// A callee and a receiver the solver dispatches it on.
type RoundSent = (super::Callee, super::solver::engine::Receiver, super::reducers::Handed);

/// Whose turn it is among the unknowns a reading of a stored row holds. Each
/// is looked at once, operands first, and again when one its equation names is
/// stepped. Where none is ready, one whose base alone is goes ahead.
struct Turns {
    /// Operands first.
    all: Vec<u32>,
    place: super::QueryMap<u32, usize>,
    now: std::vec::IntoIter<u32>,
    /// Whether those of `now` go by their base alone.
    by_base: bool,
    /// Those looked at whose base was ready, and not all else.
    on_base: Vec<u32>,
    /// How many were stepped as `now` was taken up.
    stepped: usize,
}

impl Turns {
    fn of(all: Vec<u32>) -> Turns {
        let mut turns = Turns { all: Vec::new(), place: Default::default(), now: Vec::new().into_iter(), by_base: false, on_base: Vec::new(), stepped: 0 };
        turns.operands(all);
        turns
    }

    /// `more` come before all there are.
    fn operands(&mut self, more: Vec<u32>) {
        self.all.splice(0..0, more.iter().copied());
        self.place = self.all.iter().enumerate().map(|(i, k)| (*k, i)).collect();
        self.now = more.into_iter();
        self.by_base = false;
    }

    fn next(&mut self, closed: &mut Stepped, none: &[u32]) -> Option<u32> {
        loop {
            // One went by its base: the rest wait again.
            if self.by_base && closed.taken.len() > self.stepped {
                self.on_base.extend(std::mem::take(&mut self.now));
            }
            if let Some(k) = self.now.next() {
                if closed.contains_key(&k) || none.contains(&k) {
                    continue;
                }
                return Some(k);
            }
            let freed = std::mem::take(&mut closed.holders);
            self.by_base = !freed.iter().any(|k| self.place.contains_key(k) && !closed.contains_key(k));
            let mut next = if self.by_base { std::mem::take(&mut self.on_base) } else { freed };
            next.retain(|k| self.place.contains_key(k) && !closed.contains_key(k));
            if next.is_empty() {
                return None;
            }
            next.sort_unstable_by_key(|k| self.place[k]);
            next.dedup();
            self.stepped = closed.taken.len();
            self.now = next.into_iter();
        }
    }
}

/// The unknowns a reading of a stored row stepped, each with its value. A
/// value is taken in with those it names read as theirs; one stepped after it
/// is read in only when the value is asked for, once for all of them: a chain
/// where each value names the next is read from its end, not again from its
/// start at every step. No value comes back round to itself.
#[derive(Default)]
struct Stepped {
    values: std::cell::RefCell<super::QueryMap<u32, InferredType>>,
    taken: Vec<u32>,
    /// How many of `taken` were looked into.
    looked: usize,
    /// What names those taken, since that was last asked.
    holders: Vec<u32>,
}

impl Stepped {
    fn is_empty(&self) -> bool {
        self.taken.is_empty()
    }

    fn contains_key(&self, k: &u32) -> bool {
        self.values.borrow().contains_key(k)
    }

    /// The value of `k`: it names none of those stepped.
    fn get(&self, k: u32, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<InferredType> {
        let mut open = vec![k];
        while let Some(&at) = open.last() {
            let (v, stale) = {
                let values = self.values.borrow();
                let v = values.get(&at)?;
                (v.clone(), v.passes_named().into_iter().filter(|n| values.contains_key(n)).collect::<Vec<u32>>())
            };
            let before = open.len();
            open.extend(stale.iter().copied().filter(|n| self.names_a_stepped(*n)));
            if open.len() > before {
                continue;
            }
            if !stale.is_empty() {
                let now = super::solver::engine::bind_names_in(&v, Vec::new(), order, &|n| self.values.borrow().get(&n).cloned());
                self.values.borrow_mut().insert(at, now);
            }
            open.pop();
        }
        self.values.borrow().get(&k).cloned()
    }

    /// Whether the value of `k`, as it stands, names one stepped after it.
    fn names_a_stepped(&self, k: u32) -> bool {
        let values = self.values.borrow();
        values.get(&k).is_some_and(|v| v.passes_named().iter().any(|n| values.contains_key(n)))
    }

    /// `k` is `v`, unless `v` waits for `k` itself: closed over itself it
    /// would read as the least value. Whether it was taken.
    fn insert(&mut self, k: u32, v: InferredType, order: &dyn crate::model::file_analysis::TypeOrder) -> bool {
        let v = self.read_in(v, order);
        if v.passes_named().contains(&k) {
            return false;
        }
        self.values.borrow_mut().insert(k, v);
        self.taken.push(k);
        super::solver::engine::holders_of(k, &mut self.holders);
        true
    }

    /// `v` with each unknown it names that was stepped read as its value.
    fn read_in(&self, v: InferredType, order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
        match v.passes_named().iter().any(|n| self.contains_key(n)) {
            true => super::solver::engine::bind_names_in(&v, Vec::new(), order, &|n| self.get(n, order)),
            false => v,
        }
    }

    /// Those taken since this was last asked.
    fn taken_since_last(&mut self) -> Vec<u32> {
        let new = self.taken[self.looked..].to_vec();
        self.looked = self.taken.len();
        new
    }

    /// The value of `k` read again `by`, where it names something.
    fn settle(&mut self, k: u32, order: &dyn crate::model::file_analysis::TypeOrder, by: impl Fn(&mut InferredType)) -> InferredType {
        let was = self.values.borrow()[&k].clone();
        let mut v = was.clone();
        by(&mut v);
        if v != was {
            let v = self.read_in(v, order);
            if !v.passes_named().contains(&k) {
                self.values.borrow_mut().insert(k, v.clone());
                return v;
            }
        }
        was
    }

    /// What the values name that was not stepped.
    fn names(&self) -> Vec<u32> {
        let values = self.values.borrow();
        values.values().flat_map(|v| v.passes_named()).filter(|n| !values.contains_key(n)).collect()
    }

    /// Every value.
    fn into_values(self, order: &dyn crate::model::file_analysis::TypeOrder) -> super::QueryMap<u32, InferredType> {
        for k in &self.taken {
            self.get(*k, order);
        }
        self.values.into_inner()
    }
}

/// What a callable's body is walked for.
struct EnteredWith {
    /// The receiver, as `VisitedKey` tells it.
    on: Option<String>,
    /// `None`: no call's arguments.
    passed: Option<(super::reducers::PassedArgs, bool)>,
}

/// An answer in the query's memos that goes with what it assumed.
struct AssumedBy {
    /// The frame whose closing is next to ask.
    until: u32,
    /// The frame it assumed something of, and what.
    of: u32,
    how: Assumed,
    entry: CutEntry,
}

/// The walks read beneath a frame that stand for other calls too.
enum WalksRead {
    Unsolved(Vec<WalkRead>),
    /// Whether what they gave is each reader's own answer.
    Known(bool),
}

#[derive(PartialEq)]
enum WalkRead {
    /// Of a round call.
    Round(usize),
    /// Of the frame itself, asked with `walked`, by a call that passes `passed`.
    Frame { walked: super::reducers::PassedArgs, passed: super::reducers::PassedArgs },
}

/// A round call that has answered.
#[derive(Clone)]
struct RoundMet {
    round: usize,
    answer: InferredType,
    effect: std::sync::Arc<ChaseTrace>,
    /// The frame it comes back round to, by path position and serial.
    of: (u32, u32),
}

/// What `QueryState::leave_callable` puts back.
enum CallableEntered {
    Call(u32, VisitedKey),
    Round(VisitedKey),
}

/// A callable asked for whatever the calls that come back round to it pass:
/// each argument an unknown set aside (`names`), whose equation is the join
/// of what those met so far pass (`passed`).
struct RoundCall {
    names: Vec<u32>,
    passed: super::reducers::PassedArgs,
    /// What `passed` has taken in, by place: it may stand there under another
    /// name (`one_past_few`).
    met: std::collections::HashSet<(usize, InferredType), super::FixedState>,
    whole: bool,
    /// Asked on no object: the first value it passes may be the one its body
    /// runs on.
    plain: bool,
    /// What each call that read it passes.
    read_with: std::collections::HashSet<super::reducers::PassedArgs, super::FixedState>,
    /// The path position of its own frame, while that is open.
    at: u32,
    /// The serials of the frames it was walked in.
    walked_in: Vec<u32>,
    /// The frame it comes back round to, or whose solve dispatched it.
    with: u32,
}

/// The round calls of a query. An argument no body read is in no system, so
/// nothing solved it, and nothing waits on it.
#[derive(Default)]
struct Rounds(Vec<RoundCall>);

/// Which arguments a walk looked at.
struct LookedAt {
    /// As far as the frames it was in, or came back to, have closed.
    surely: super::Binders,
    /// With every one it handed to a frame still open.
    at_most: super::Binders,
}

impl Rounds {
    /// What a call that passes `args` reads, and of which of the round calls
    /// `asked` of its callee, each with the name of its answer: the one that
    /// takes it in.
    /// `None`: it asks its own (`widened`), as where those asked are solved
    /// for less, count their places otherwise, or only the syntax of one
    /// differs (`f($x)`, `f(g())`): read off whichever came first, the answer
    /// would turn on the order.
    fn read(&mut self, asked: &[(u32, usize)], args: &super::reducers::PassedArgs, whole: bool, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<(usize, InferredType)> {
        let &(name, round) = asked.iter().rev().find(|(_, r)| self.0[*r].takes(args, whole, order))?;
        if !self.0[round].read_with.contains(args) {
            self.0[round].read_with.insert(args.clone());
        }
        Some((round, InferredType::pending(name)))
    }

    /// `args`, which none of `asked` takes in, as a round call of its own
    /// walks for them, and whether they are the whole of what it passes.
    ///
    /// How many places a recursion counts has no end (`f(@_, 1)`), so the
    /// first call that counts them otherwise than one asked before asks for a
    /// call that passes anything, which takes in every one after it that
    /// passes no fewer than those did: `f(@_, 1)` never passes the 1 first,
    /// if no call passes nothing.
    ///
    /// One that counts them alike asks for anything in a place that holds
    /// more than the last one counted alike was solved for, and did so once before. The first time,
    /// that one may have met too few of the calls. Again, and the place may
    /// hold what the last one answered (`{@_}` handed on), so there is no end
    /// of what it is asked for next. A place grows once and is anything the
    /// next time, so a callee has at most twice as many round calls as places,
    /// one, and those that pass anything, each fewer than the last.
    fn widened(&self, asked: &[(u32, usize)], mut args: super::reducers::PassedArgs, whole: bool, order: &dyn crate::model::file_analysis::TypeOrder) -> (super::reducers::PassedArgs, bool) {
        let counts_otherwise = |r: &RoundCall| r.whole != whole || r.passed.len() != args.len();
        if asked.iter().any(|(_, r)| counts_otherwise(&self.0[*r])) {
            let least = asked.iter().map(|(_, r)| self.0[*r].passed.at_least()).fold(args.at_least(), usize::min);
            return (super::reducers::PassedArgs::new(vec![InferredType::Unknown; least]), false);
        }
        let alike: Vec<&super::reducers::PassedArgs> = asked.iter().map(|(_, r)| &self.0[*r]).filter(|r| r.lines_up(&args, whole)).map(|r| &r.passed).collect();
        let Some(last) = alike.last() else { return (args, whole) };
        for (i, a) in args.iter_mut().enumerate() {
            let grew = || alike.windows(2).any(|w| !is_no_wider(&w[1][i], &w[0][i], order));
            if matches!(last[i], InferredType::Unknown) || (!is_no_wider(a, &last[i], order) && grew()) {
                *a = InferredType::Unknown;
            }
        }
        (args, whole)
    }
}

impl Drop for Rounds {
    fn drop(&mut self) {
        let unread: Vec<u32> = self.0.iter().flat_map(|r| &r.names).copied().filter(|&n| super::solver::engine::is_deferred(n)).collect();
        super::solver::engine::forget_solved(&unread);
    }
}

impl RoundCall {
    fn lines_up(&self, args: &super::reducers::PassedArgs, whole: bool) -> bool {
        lines_up(&self.passed, self.whole, args, whole)
    }

    /// Whether it was asked for a call that passes anything, and `args` are
    /// no fewer than it was asked for.
    fn passes_anything(&self, args: &super::reducers::PassedArgs) -> bool {
        !self.whole && self.passed.len() <= args.at_least() && self.passed.iter().all(|t| matches!(t, InferredType::Unknown))
    }

    /// Take in a call that passes `args`, if it passes them in the same
    /// places (any do where it was asked for a call that passes anything) and
    /// the system the unknowns are of is still to be solved, or was solved for
    /// as much; whether it did.
    fn takes(&mut self, args: &super::reducers::PassedArgs, whole: bool, order: &dyn crate::model::file_analysis::TypeOrder) -> bool {
        use super::solver::engine as eng;
        if self.passes_anything(args) {
            return true;
        }
        if !self.lines_up(args, whole) {
            return false;
        }
        let itself = |i: usize, a: &InferredType| matches!(a, InferredType::Pending { pass } if *pass == self.names[i]);
        let wider: Vec<(usize, &InferredType)> = args.iter().enumerate().filter(|&(i, a)| !itself(i, a) && !self.met.contains(&(i, a.clone())) && !is_no_wider(a, &self.passed[i], order)).collect();
        if !wider.iter().all(|&(i, _)| eng::is_deferred(self.names[i])) {
            crate::util::ghost_stats::count("args.round_call.solved");
            return false;
        }
        for (i, a) in wider {
            // Each call may pass an unknown of its own: past a few, those met so
            // far go by one name, or the last of N calls would list N.
            self.passed[i] = one_past_few(crate::model::file_analysis::join(&self.passed[i], a, order));
            self.met.insert((i, a.clone()));
            eng::widen_frame(self.names[i], self.passed[i].clone());
        }
        true
    }
}

/// Whether two calls pass their arguments in the same places.
fn lines_up(a: &super::reducers::PassedArgs, a_whole: bool, b: &super::reducers::PassedArgs, b_whole: bool) -> bool {
    a_whole == b_whole && a.len() == b.len() && a.passed_as() == b.passed_as()
}

/// Whether a body walked for `with` was walked for `args`.
fn takes_in(with: &super::reducers::PassedArgs, with_whole: bool, args: &super::reducers::PassedArgs, whole: bool, order: &dyn crate::model::file_analysis::TypeOrder) -> bool {
    // One walked for any object of the class was walked for this one.
    if with.object().is_none() && args.object().is_some() {
        return takes_in(with, with_whole, &args.clone().on_any(), whole, order);
    }
    lines_up(with, with_whole, args, whole) && args.iter().zip(with.iter()).all(|(a, w)| is_no_wider(a, w, order))
}

/// Whether a place that may hold `wide` may hold every value of `t`.
fn is_no_wider(t: &InferredType, wide: &InferredType, order: &dyn crate::model::file_analysis::TypeOrder) -> bool {
    t == wide || matches!(wide.without_hope(), InferredType::Unknown) || crate::model::file_analysis::join(wide, t, order) == *wide
}

/// The calls a query has dispatched to fill their cases, and which of them
/// each unknown was minted under. A dispatch may fill a system of its own,
/// so they nest, and the record is the query's: a call met in an outer fill
/// was minted under every call dispatched down to it.
///
/// The frames of the callables a walk goes through are kept with them: the
/// calls such a body makes are filled after its frame has closed, and come
/// back round to it all the same.
#[derive(Default)]
struct Dispatches {
    all: Vec<Under>,
    /// The one running from each name on, in the order of the names.
    from: Vec<(u32, Option<usize>)>,
    running: Option<usize>,
}

struct Under {
    what: MetUnder,
    under: Option<usize>,
}

enum MetUnder {
    /// A question asked for no call: a call met under it comes back round to
    /// nothing above.
    Afresh,
    Call { call: u32, on: super::solver::engine::Receiver },
    Frame(Walked),
}

/// A callable's frame: what it was asked, and the name it answers by once
/// it has one.
#[derive(Clone)]
struct Walked {
    att: WitnessAttachment,
    on: Option<String>,
    demand: Option<super::CallDemand>,
    /// `None`: asked for no call's arguments, so for any.
    args: Option<(super::reducers::PassedArgs, bool)>,
    round: Option<usize>,
    name: Option<u32>,
}

/// What a dispatched call comes back round to: a call dispatched before it,
/// or a frame its walk went through.
enum RoundTo {
    Call(u32),
    Frame(Walked),
}

/// How a call comes back round.
enum Round {
    To(RoundTo),
    /// To the same callee on the same receiver, asked for a value read
    /// another way (`f()` in a list, met under `scalar f()`): that answers
    /// nothing for this one, which is asked by name. Its body is open, so
    /// `ReducerRegistry::answer_round` walks it once for all such calls: for
    /// what each passes, N lines that call their own method are walked N
    /// times.
    ReadOtherwise,
}

impl Dispatches {
    fn enter(&mut self, what: MetUnder) -> usize {
        let made = self.all.len();
        self.all.push(Under { what, under: self.running });
        self.run(Some(made));
        made
    }

    /// Enters a question asked for no call, unless one was just entered.
    fn afresh(&mut self) -> Option<usize> {
        let running = &self.all[self.running?].what;
        (!matches!(running, MetUnder::Afresh)).then(|| self.enter(MetUnder::Afresh))
    }

    fn leave(&mut self, made: usize) {
        self.run(self.all[made].under);
    }

    fn run(&mut self, now: Option<usize>) {
        self.running = now;
        self.from.push((super::solver::engine::next_aux(), now));
    }

    /// The frame `made` answers by `name` from here on.
    fn name(&mut self, made: usize, name: u32) {
        if let MetUnder::Frame(walked) = &mut self.all[made].what {
            walked.name = Some(name);
        }
    }

    /// The call or frame the unknown `name` was minted under.
    fn minted_under(&self, name: u32) -> Option<usize> {
        let i = self.from.partition_point(|(from, _)| *from <= name).checked_sub(1)?;
        self.from[i].1
    }

    /// What `send`, on the receiver `on`, comes back round to: the same
    /// callee on the same receiver, that `send` was met under. While the
    /// callee's frame is on the path, `ReducerRegistry::answer_round` answers
    /// such a call; this one is answered by `QueryState::dispatch_round`, by
    /// the same rule. A call dispatched here has left the path it was met on,
    /// so what it came from is read off the names each dispatch and frame set
    /// aside. Without it a recursion that wraps its arguments
    /// (`$self->m({@_})`) meets a new call each round, for ever.
    fn round_of(&self, send: u32, op: &super::solver::engine::AuxOp, on: &super::solver::engine::Receiver, asked: Option<&(WitnessAttachment, Option<String>)>) -> Option<Round> {
        use super::solver::engine::{aux_of, AuxOp};
        let AuxOp::Send(call) = op else { return None };
        let mut at = self.minted_under(send);
        let mut otherwise = None;
        while let Some(made) = at.map(|at| &self.all[at]) {
            match &made.what {
                MetUnder::Call { call: outer, on: outer_on } => match aux_of(*outer).map(|a| a.op) {
                    Some(AuxOp::Send(o)) if outer_on == on && o.callee == call.callee => match o.demand == call.demand {
                        true => return Some(Round::To(RoundTo::Call(*outer))),
                        false => {
                            otherwise = Some(Round::ReadOtherwise);
                            at = self.minted_under(*outer);
                        }
                    },
                    _ => at = self.minted_under(*outer),
                },
                MetUnder::Afresh if !call.args.being_solved() => return otherwise,
                MetUnder::Afresh => at = made.under,
                // A body asked for no call stands on its own likewise.
                MetUnder::Frame(walked) if walked.args.is_none() && walked.round.is_none() && !call.args.being_solved() => return otherwise,
                MetUnder::Frame(walked) => {
                    if asked.is_some_and(|(att, on)| *att == walked.att && *on == walked.on) {
                        if walked.demand == call.demand.demand {
                            return Some(Round::To(RoundTo::Frame(walked.clone())));
                        }
                        otherwise = Some(Round::ReadOtherwise);
                    }
                    at = made.under;
                }
            }
        }
        otherwise
    }
}

/// A question a call asks: all that its answer hangs on.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Asking {
    bag: super::BagId,
    callee: Callee,
    /// Where the call stands, for a callee that is a value read there.
    site: Option<Point>,
    receiver: InferredType,
    demand: Handed,
    passes: ArgCount,
    args: PassedArgs,
    /// What the call gives where the receiver may have no such method, which
    /// two operators that ask one method need not share.
    otherwise: Option<InferredType>,
}

/// What a question a call asks has for its answer.
enum Entry {
    /// It is being asked. Whoever meets it holds its name.
    Asked { name: u32, met: bool },
    /// What the callee answers, over the unknowns of its body.
    Answered(InferredType),
    /// That, as the equation of a name of its own.
    Named(u32),
    /// The engine answers nothing for it.
    Nothing,
}

/// What answers a call that comes back round.
enum TakenIn {
    /// The unknown the call it comes back to is, or a round call's.
    By(InferredType),
    /// The frame it comes back to, asked again with what that was asked.
    Again(PassedArgs),
}

/// The calls and member reads of a system whose cases are being filled.
struct Filling {
    /// What this fill leaves for later.
    fill: super::solver::engine::Fill,
    /// The system's unknowns, as far as it has been read.
    inside: std::collections::HashSet<u32, crate::model::witnesses::FixedState>,
    sends: Vec<FilledSend>,
    /// Where each call stands in `sends`.
    at: super::QueryMap<u32, usize>,
    /// The receivers of each, as the cases stand.
    on: super::solver::engine::Dispatched,
    /// The names the frame's body holds, as last looked at.
    in_body: Vec<u32>,
    /// Whether a dispatch may have settled a name since the last look.
    moved: bool,
    /// Whether a call was left out since the system was last read.
    cut: bool,
}

struct FilledSend {
    name: u32,
    op: super::solver::engine::AuxOp,
    /// What the fill of another system filed: an answer to reuse where this
    /// fill reaches its receiver too. Counted before that, a class the call
    /// can no longer be would feed its answer to every call below and stay
    /// an equation of the system for good.
    filed: SendCases,
    cases: SendCases,
    /// Whether the call's equation is still to be given `cases`.
    unfiled: bool,
}

impl Filling {
    /// The system of a frame whose body is `body`, nothing of it read yet.
    fn of(body: &InferredType) -> Self {
        Filling {
            fill: super::solver::engine::Fill::begin(),
            inside: Default::default(),
            sends: Vec::new(),
            at: Default::default(),
            on: super::solver::engine::Dispatched::following(),
            in_body: body.passes_named().to_vec(),
            moved: false,
            cut: false,
        }
    }

    /// The receivers of the call `send`, of the system of frame `name`, that
    /// no look before found, as the cases stand; and how many it has.
    fn look(&mut self, send: usize, name: u32, body: &InferredType) -> (usize, super::solver::engine::Receivers) {
        // A body in hand is another once a name it held has a value.
        if self.in_body[..] != body.passes_named()[..] {
            self.in_body = body.passes_named().to_vec();
            self.on.written(name);
        }
        let filled = |k: u32| self.at.get(&k).map(|&j| self.sends[j].cases.values().flatten().collect());
        self.on.of(self.sends[send].name, &super::solver::engine::InHand { frame: Some((name, body)), filling: &filled })
    }

    /// What the call `send` answers on `receiver` by the case of one of
    /// `others` that stands for it (`Value::stands_for`), so asking this one
    /// again adds nothing. An object held under both is asked twice
    /// otherwise, and in a class whose methods all call each other each
    /// asking walks all of them.
    fn answered_for(&self, send: usize, receiver: &InferredType, others: &super::solver::engine::Receivers, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<Option<InferredType>> {
        let send = &self.sends[send];
        let call = matches!(send.op, super::solver::engine::AuxOp::Send(_));
        call.then(|| others.iter().filter(|(_, o)| o.stands_for(receiver, order)).find_map(|(k, _)| send.cases.get(k).cloned())).flatten()
    }

    /// Give the call `send` its case for the receiver `key`.
    fn fill(&mut self, send: usize, key: super::solver::engine::Receiver, ret: Option<InferredType>) {
        let send = &mut self.sends[send];
        if let Some(t) = &ret {
            self.on.gains(send.name, t.clone());
        }
        send.cases.insert(key, ret);
        send.unfiled = true;
    }

    /// Leave the call `send` to be asked for what its arguments come to.
    fn hold(&mut self, send: usize) {
        self.fill.holds_back(self.sends[send].name);
    }

    /// Take the unknowns `system` in; whether one of them is a call or a
    /// member read not met before.
    fn take_in(&mut self, system: Vec<u32>, bag: &WitnessBag) -> Result<bool, SendGap> {
        use super::solver::engine as eng;
        let met = self.sends.len();
        for name in system {
            if !self.inside.insert(name) {
                continue;
            }
            self.moved = true;
            let Some(op) = eng::aux_of(name).map(|a| a.op) else { continue };
            let Some(filed) = op.cases().map(|held| held.iter().cloned().collect()) else { continue };
            if matches!(&op, eng::AuxOp::Send(c) if !c.fills_in(bag)) {
                return Err(SendGap::Why("send_foreign_bag"));
            }
            self.at.insert(name, self.sends.len());
            self.sends.push(FilledSend { name, op, filed, cases: Default::default(), unfiled: false });
            // Read by its cases from here on, not by what is filed.
            self.on.written(name);
        }
        Ok(self.sends.len() > met)
    }

    /// The call `send` waits for another system's name now, and with it all
    /// that reads it: they go with that name's system. What only they
    /// reached is let go when the system is next read (`cut`): read afresh
    /// for each call left out, a system whose calls all wait is walked whole
    /// once for every one of them. Where the call at `next` stands after.
    fn leave_out(&mut self, send: usize, next: usize) -> usize {
        self.moved = true;
        self.cut = true;
        let mut out = vec![self.sends[send].name];
        let mut readers = Vec::new();
        while let Some(k) = out.pop() {
            if self.inside.remove(&k) {
                readers.clear();
                super::solver::engine::holders_of(k, &mut readers);
                out.extend(readers.iter().filter(|r| self.inside.contains(r)));
            }
        }
        self.keep_inside(next)
    }

    /// The system is `system` now: the calls out of it are another's.
    fn keep_only(&mut self, system: &[u32]) {
        let system: super::QuerySet<u32> = system.iter().copied().collect();
        self.inside.retain(|k| system.contains(k));
        self.keep_inside(0);
    }

    /// Drop the calls no longer `inside`. Where the call at `next` stands
    /// after.
    fn keep_inside(&mut self, next: usize) -> usize {
        let next = self.sends[..next].iter().filter(|s| self.inside.contains(&s.name)).count();
        for gone in self.sends.extract_if(.., |s| !self.inside.contains(&s.name)) {
            // Read by what is filed from here on.
            self.on.written(gone.name);
        }
        self.at = self.sends.iter().enumerate().map(|(i, s)| (s.name, i)).collect();
        self.fill.keeps(|n| self.at.contains_key(&n));
        next
    }
}

/// Why the calls of a system have no cases.
enum SendGap {
    /// The system waits for a name of another's (`engine::waited_for_by`).
    Open,
    Why(&'static str),
}

/// Whether `t` is, or has an arm that is, a name the solver holds bare.

fn holds_solver_name(t: &InferredType) -> bool {
    t.holds_solver_name()
}

/// What a read into `t` reads, as `InferredType::top_where_unsolved`, except a
/// name the solver holds bare, which stays: a read into it is a term of its
/// system (an aux unknown), never the top read now.
fn top_where_not_held(t: InferredType, order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
    match holds_solver_name(&t) {
        true => arm_by_arm(t, order, &|t| top_where_not_held(t, order), &|name| name),
        false => t.into_top_where_unsolved(order),
    }
}

/// `t` as the receiver a call hands on (`InferredType::into_invocant`). A
/// name the solver holds bare may turn out to be a string naming a class,
/// so what stands for it is a term over the name, never the name as it is.
fn invocant_where_not_held(t: InferredType, order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
    use super::solver::engine;
    match holds_solver_name(&t) {
        true => arm_by_arm(t, order, &|t| invocant_where_not_held(t, order), &|t| match t.is_pending() {
            true => engine::mint_aux(t, engine::AuxOp::Project(ProjectionStep::Invocant)),
            false => t.into_invocant(),
        }),
        false => t.into_top_where_unsolved(order).into_invocant(),
    }
}

/// `t` with `part` of each value inside its wrappers and each arm of its
/// union, joined again; `one` of a value that is neither.
fn arm_by_arm(
    t: InferredType,
    order: &dyn crate::model::file_analysis::TypeOrder,
    part: &dyn Fn(InferredType) -> InferredType,
    one: &dyn Fn(InferredType) -> InferredType,
) -> InferredType {
    use crate::model::file_analysis::{join, join_all};
    match t {
        InferredType::Union(arms) => {
            let read: Vec<InferredType> = arms.iter().map(|a| part(a.clone())).collect();
            join_all(&read, order).unwrap_or(InferredType::Unknown)
        }
        InferredType::Hopefully(inner) => InferredType::hoped(part(*inner)),
        InferredType::Optional(inner) => join(&part(*inner), &InferredType::Undef, order),
        InferredType::Open(inner, by) => InferredType::with_beside(part(*inner), by, InferredType::Unknown, order),
        t => one(t),
    }
}

/// Whether the definition at `att` states a write of the arguments its
/// callable is handed: `Some(true)` where it or an effect attachment it
/// edges to does, `Some(false)` where every one it reaches is this file's
/// and none does, `None` where an edge leaves for one this file holds
/// nothing of (a parent's member elsewhere), which says nothing.
fn arg_writes_stated(bag: &WitnessBag, att: &WitnessAttachment) -> Option<bool> {
    let mut seen: Vec<WitnessAttachment> = Vec::new();
    let mut work = vec![att.clone()];
    while let Some(a) = work.pop() {
        if seen.contains(&a) {
            continue;
        }
        let mut any = false;
        for w in bag.iter_attachment(&a) {
            any = true;
            match &w.payload {
                WitnessPayload::Effect(Effect::Ends(e)) if e.contains(Ends::WRITES_ARGS) => return Some(true),
                WitnessPayload::Edge(t) if t.asks_effects() => work.push(t.clone()),
                _ => {}
            }
        }
        // A callable's own effects say nothing only where its body states
        // nothing; a member reached by an edge and holding nothing here is
        // another file's.
        if !any && !seen.is_empty() && !matches!(a, WitnessAttachment::SymbolEffects(_)) {
            return None;
        }
        seen.push(a);
    }
    Some(false)
}


/// The meets `uses` make, in the order they are made. A context that says
/// more of the value says all a lesser one does: of the scalar uses, the
/// greatest names what the others left untyped.
fn meets_of(uses: impl Iterator<Item = Use> + Clone) -> impl Iterator<Item = Use> {
    let scalar = uses.clone().filter_map(|u| match u {
        Use::Scalar(s) => Some(s),
        Use::Ref(_) | Use::Failed(_) | Use::Reference | Use::Kind(_) | Use::Number { .. } => None,
    }).max();
    uses.filter(|u| !matches!(u, Use::Scalar(_))).chain(scalar.map(Use::Scalar))
}

/// `v` met with each of `uses` (`meet_uses`).
fn meet_all(uses: &[Use], q: &ReducerQuery, v: ReducedValue) -> ReducedValue {
    let order = class_order(q);
    let unsolved = |t: &InferredType| {
        matches!(t.without_hope(), InferredType::Pending { pass } if super::solver::engine::solves(*pass))
            && t.without_hope().is_pending()
    };
    let held = |by: Use| {
        move |t: &InferredType| {
            // A held value under an absence or undef mark is held whole,
            // the mark with it.
            let core = match t.without_hope() {
                InferredType::Optional(inner) => &**inner,
                core => core,
            };
            let holds = match core {
                InferredType::Union(arms) => arms.iter().any(unsolved),
                core => unsolved(core),
            };
            match holds {
                true => super::solver::engine::mint_aux(t.clone(), super::solver::engine::AuxOp::Project(ProjectionStep::Admits(by))),
                false => t.clone(),
            }
        }
    };
    let mut t = match v {
        ReducedValue::Type(t) => Some(t),
        ReducedValue::None => None,
        other => return other,
    };
    let silent = t.is_none();
    for by in meets_of(uses.iter().copied()) {
        let base = t.take().unwrap_or(InferredType::Unknown);
        t = Some(base.used_by(by, order, &mut held(by)));
    }
    // A use that says nothing of the value is no answer where there was none.
    if silent && t == Some(InferredType::Unknown) {
        t = None;
    }
    t.map_or(ReducedValue::None, ReducedValue::Type)
}

/// How many unknowns an answer lists before it is one itself.
const UNKNOWNS_LISTED: usize = 4;

/// What `\@a` or, for a `hash`, `\%h` gives of a container read as `t`.
fn reference_to(t: &InferredType, hash: bool, order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
    t.referenced(hash, order).unwrap_or_else(|| InferredType::bare_reference(hash))
}

/// An answer over many unknowns, held by a name of its own: whoever joins it
/// or reads out of it then takes one name, not a list as long as all that ran
/// before it.
fn named_past_few(v: ReducedValue) -> ReducedValue {
    match v {
        ReducedValue::Type(t) => ReducedValue::Type(one_past_few(t)),
        v => v,
    }
}

/// `t` under a name of its own where it lists many unknowns.
fn one_past_few(t: InferredType) -> InferredType {
    use super::solver::engine::{mint_aux, AuxOp};
    match t.passes_named().len() > UNKNOWNS_LISTED {
        true => mint_aux(t, AuxOp::Relay { writes: Vec::new() }),
        false => t,
    }
}

/// The list `op` makes of a value no unknown names, by the solver's one
/// rule; any list where the solver cannot hold or print it.
fn list_made(base: &InferredType, op: crate::model::file_analysis::ListOp, order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
    super::solver::engine::read_closed(base, &ProjectionStep::List(op), order).unwrap_or(InferredType::ArrayRef.dereferenced(false).unwrap_or(InferredType::Unknown))
}

/// The list the entries `base` holds give (`ProjectionStep::Entries`), by
/// the solver's one rule; any list where the solver cannot hold or print it.
fn entries_listed(base: &InferredType, step: &ProjectionStep, form: crate::model::file_analysis::ListForm, order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
    super::solver::engine::read_closed(base, step, order).unwrap_or_else(|| InferredType::list_of(InferredType::Unknown, form))
}

/// A place's write that only opens what it finds (`mutation_extension::escapes`).
pub(super) fn is_escape(w: &Witness) -> bool {
    matches!(&w.payload, WitnessPayload::Extend(x) if super::mutation_extension::escapes(&x.hops, x.value.as_ref()))
}

impl ReducerRegistry {
    /// What `step` reads out of `base_raw`, the value its base answered:
    /// the registry's one rule for a projection, shared by the chase and by
    /// a stored system read once its binders are supplied.
    /// A residual answer (`IndexReads::residual`) read by the caller `q`:
    /// its receiver and arguments bound in, each read and write out of a
    /// value they close done as the registry does it, each exit asked of
    /// `q`'s index, then its calls filled and its system solved. `Err` names
    /// what kept it from closing.
    /// The asked key's system on the decoded `full`: the chase run with the
    /// receiver and each argument free and every exit held as a question
    /// (`IndexReads::residual`), in a scope and a memo of its own.
    fn residual_row(&self, bag: &WitnessBag, of: &BagContext, q: &ReducerQuery, ladder: &ClassLadder) -> super::solver::stored::StoredRow {
        let id = bag.id();
        let mut solved = EdgeMemo { answers: with_scope_held(|kept: &mut stored::Kept| kept.take(id)), ..Default::default() };
        let ctx = of.reading(super::IndexReads::residual(q.attachment.clone()));
        let (row, _) = self.edge_row(bag, &ctx, &q.derive(q.attachment), |q| ladder.keep_arity(q), &mut solved, super::solver::stored::store);
        with_scope_held(|kept: &mut stored::Kept| kept.put(id, solved.answers));
        row
    }

    /// The arguments of `sub`, of its first `places`, that what `read` holds
    /// turns on: those its system names with each of them left free, every
    /// question to another file held (`residual_row`). `stated`: the ones the
    /// sub's body states itself.
    pub(crate) fn arguments_read(&self, bag: &WitnessBag, of: &BagContext, read: super::BodyRead, sub: crate::model::file_analysis::SymbolId, places: usize, stated: &[InferredType]) -> Vec<usize> {
        use super::solver::engine as eng;
        let entered = super::reducers::EnteredBy::left_free(sub, places, stated);
        let att = match read {
            super::BodyRead::Place { place, .. } => WitnessAttachment::Place(Box::new(place.clone())),
            super::BodyRead::Expr(at) => WitnessAttachment::Expr(at),
        };
        let ctx = of.reading(super::IndexReads::outside_held());
        let mut state = QueryState::new(None);
        // What it leaves open is read below and closed by nobody.
        let before = state.solver_scope.with_exits(eng::Exits::default());
        let q = ReducerQuery::new(&att, Some(&ctx)).entered_by(bag, Some(&entered)).forced();
        let raw = match read {
            super::BodyRead::Place { place, at } if place.path.is_empty() => self.query_variable_part(bag, &ctx, place, Some(at), Some(&q), Reads::Whole, &mut state),
            super::BodyRead::Place { at, .. } => self.query_rec(bag, &q.at(Some(at)), &mut state).handed_on(),
            super::BodyRead::Expr(_) => self.query_rec(bag, &q, &mut state).handed_on(),
        };
        let named = raw.as_ref().map(eng::free_reached).unwrap_or_default();
        state.solver_scope.keep_exits(before);
        match state.gave_up {
            true => (stated.len()..places).collect(),
            // The receiver comes first among the free.
            false => named.into_iter().filter_map(|k| k.checked_sub(1)).map(|n| n as usize).filter(|n| *n < places).collect(),
        }
    }

    /// `ask`'s system on `full`: its receiver, where it has one, and each
    /// place it passes free, asked as `shape` keeps it, with `reads` saying
    /// where it stops. `solved` holds what
    /// other keys of the same bag answered, and takes what this one adds.
    /// With the row, what the answer read of how it was asked: an ask that
    /// differs only in the rest has the same system. `write` takes the system
    /// down while the run's unknowns still stand.
    pub(crate) fn edge_row<S>(
        &self,
        bag: &WitnessBag,
        ctx: &BagContext,
        ask: &ReducerQuery,
        shape: impl for<'q> Fn(ReducerQuery<'q>) -> ReducerQuery<'q>,
        solved: &mut EdgeMemo,
        write: impl FnOnce(&InferredType) -> Result<S, super::solver::stored::Unstorable>,
    ) -> (super::solver::stored::StoredRow<S>, super::Binders) {
        use super::solver::engine as eng;
        let places = ask.args().passed_values().on_any();
        let frees = super::reducers::PassedArgs::passed_like((1..=places.len() as u32).map(eng::free).collect(), places.passed_as());
        let free_q = shape(ask.derive(ask.attachment).at(None))
            .with_values_handed(ask.receiver().is_some().then(|| eng::free(0)), ask.args().standing_for(frees, ask.arity_hint()))
            .with_context(Some(ctx))
            // A right side left lazy is typed by its site in this bag, which
            // no row can name.
            .forced();
        // The answers one residual run computed that a fresh run computes
        // the same (clean, naming no unknown but the free ones and what other
        // files answer) serve the next run over the same bag.
        let mut own = QueryState::new(ctx.index.lookup().map(super::session::AsOf::now));
        own.earlier = std::mem::take(&mut solved.answers);
        own.earlier_by_reads = std::mem::take(&mut solved.by_reads);
        own.earlier_write_folds = std::mem::take(&mut solved.write_folds);
        let before = own.solver_scope.with_exits(std::mem::take(&mut solved.exits));
        let raw = (*self.query_rec(bag, &free_q, &mut own).filed()).clone();
        // What a system given up says less of, the file's equations say.
        if let Some(reads) = ctx.index.left_open().filter(|_| own.gave_up) {
            reads.unsaid.set(true);
        }
        let row = match &raw {
            ReducedValue::Type(t) => match write(t) {
                Ok(sys) => super::solver::stored::StoredRow::System(sys),
                Err(why) => {
                    crate::util::ghost_stats::count(why.tag());
                    super::solver::stored::StoredRow::Decode(why)
                }
            },
            ReducedValue::None => super::solver::stored::StoredRow::Nothing,
            ReducedValue::Effects(_) => super::solver::stored::StoredRow::Decode(super::solver::stored::Unstorable::Filled),
        };
        // Rows read one by one (`residual_row`) hand on their answers alone,
        // so none of those may name what this run made.
        let exits = Some(own.solver_scope.keep_exits(before)).filter(|_| ctx.index.left_open().is_some()).unwrap_or_default();
        *solved = own.take_edge_memo(free_q.context.is_some_and(|ctx| !ctx.scopes.is_empty()), asked_under(&free_q), exits);
        (row, own.into_effect(&free_q).reads)
    }

    /// A stored system answered for the asker: loaded under names of this
    /// query's own and answered over an empty bag (`WitnessBag::of_row`), its
    /// facts read through the index alone. `None` when it could not be.
    /// `row` answering `q`, instantiated with the receiver and arguments
    /// the asker hands another file (`arg_leaving`).
    fn answer_stored(&self, cached: &std::sync::Arc<crate::model::file_analysis::CachedModule>, bag: &WitnessBag, q: &ReducerQuery, ladder: &ClassLadder, state: &mut QueryState, row: &super::solver::stored::StoredRow, receiver: Option<InferredType>, args: CallArgs) -> Option<ReducedValue> {
        let ctx = q.context?;
        let no_packages: crate::model::file_analysis::PackageTable = Default::default();
        let no_scopes = Default::default();
        let pack = crate::model::file_analysis::PackFacts { names: ctx.pack.names.clone(), ..Default::default() };
        let bare = BagContext {
            file: None,
            asked_in: Some(&cached.path),
            scopes: &no_scopes,
            symbols: SymbolTable::empty(),
            pack: &pack,
            imports: &cached.analysis.imports,
            index: super::IndexReads::new(ctx.index.answering()),
            package_parents: &no_packages,
            rails: ctx.rails,
            containers: ctx.containers,
            plugin_code: crate::model::file_analysis::PluginCode::NONE,
            stands_in: None,
            row_of: Some(cached),
            equations: None,
            lattice: ctx.lattice,
            member_spaces: ctx.member_spaces,
            iteration: ctx.iteration,
            variable_holds: ctx.variable_holds,
        };
        let reader = ladder.keep_arity(q.derive(q.attachment)).with_context(Some(&bare)).with_values_handed(receiver, args);
        let answer = self.read_row(bag, &reader, state, row);
        q.read(reader.take_reads());
        answer
    }

    /// `row` with what `reader` passes put in, its questions asked in the
    /// reader's context. `None`: it cannot be read, and the file is.
    fn read_row(&self, bag: &WitnessBag, reader: &ReducerQuery, state: &mut QueryState, row: &super::solver::stored::StoredRow) -> Option<ReducedValue> {
        use super::solver::stored::StoredRow;
        let sys = match row {
            StoredRow::Nothing => return Some(ReducedValue::None),
            StoredRow::Decode(_) => return None,
            StoredRow::System(sys) => sys,
        };
        let askers = super::solver::engine::AnothersOwn::so_far(PASS_NAMES.get());
        let t = super::solver::stored::load(sys)?;
        let loaded = super::solver::engine::aux_reached(&t);
        let r = self.answer_residual(bag, reader, state, &t, askers);
        // The row's own unknowns are gone with its answer, those it no
        // longer reaches too (a question answered nothing, a bound name).
        super::solver::engine::forget_unread(&loaded, &r.as_ref().ok().and_then(Option::as_ref).map(|t| t.passes_named()).unwrap_or_default());
        match r {
            Ok(Some(t)) => Some(ReducedValue::Type(t)),
            Ok(None) => Some(ReducedValue::None),
            Err(why) => {
                crate::util::ghost_stats::count(&format!("stored.unanswered.{why}"));
                None
            }
        }
    }

    /// A held question asked with the values it was given.
    fn answer_ask(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, base: &InferredType, ask: &super::solver::engine::AskCall) -> Option<InferredType> {
        use super::solver::engine as eng;
        let ask = &ask.measured(&|t| measured_spread(t, class_order(q)));
        let recv = ask.on_receiver.then(|| base.clone());
        match &ask.question {
            eng::Question::Call(callee @ Callee::Overload { .. }) => {
                let rest = ask.otherwise.clone().unwrap_or(InferredType::Unknown);
                Some(self.operand_gives(bag, q, state, Point::new(0, 0), callee, base, ask.args.clone(), ask.arity, ask.demand, rest))
            }
            eng::Question::Call(callee) => self.dispatch_invoke(bag, q, state, Point::new(0, 0), callee, recv, ask.args.clone(), ask.arity, ask.demand).answer(),
            eng::Question::Value { on } => {
                let mut args = ask.args.clone();
                let invocant = if *on { args.take_first() } else { None };
                self.call_value(bag, q, state, base, invocant, args, ask.arity, ask.demand)
            }
            // The contract of the callee this row's key
            // dispatched to, applied to what the reader
            // passes: what decoding the file would answer.
            eng::Question::Stated(re) => {
                let q = ask.asked(q.derive(q.attachment)).with_receiver(recv);
                super::reducers::eval_return_expr(&self.seen(bag, &q, state, re), &q)
            }
            eng::Question::Spelled { writer } => {
                let mut passed = ask.args.clone();
                let method = passed.take_first()?;
                self.dispatch_spelled(bag, q, state, &method, recv, writer.as_deref(), passed, ask.arity, ask.demand)
            }
            eng::Question::Constructed => self.constructed(bag, &ask.asked(q.derive(q.attachment)).with_receiver(recv), state),
            // Held for a digest alone: no index is asked.
            eng::Question::HoldsIf(_) | eng::Question::HoldsIfAny(_) => None,
            eng::Question::Read(att) => {
                // A callable is entered under its receiver's
                // `Self`, as every dispatch enters one; a
                // slot is read under the receiver as held,
                // so a read of the slot being read is the
                // same question and closes its loop.
                let returns = matches!(att, WitnessAttachment::Member { aspect: MemberAspect::Returns | MemberAspect::Beneath(_), .. });
                let under = if returns { self_receiver(recv.clone(), q.context) } else { recv.clone() };
                let rq = ask.asked(q.derive(att)).with_receiver(under);
                let read = self.query_rec(bag, &rq, state).handed_on();
                if returns { read.map(|t| settle_self(state, t, rq.keyed().receiver.as_ref(), recv.as_ref(), None, &ask.args, class_order(q))) } else { read }
            }
        }
    }

    /// The first question of `waiting` that can be asked with what is not
    /// known yet, `closed` put in, and what it answers.
    fn ask_held(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, waiting: &[u32], closed: &Stepped) -> Option<(u32, Option<InferredType>)> {
        use super::solver::engine as eng;
        let asks = |a: &eng::Aux| matches!(&a.op, eng::AuxOp::Ask(ask) if !matches!(ask.question, eng::Question::HoldsIf(_) | eng::Question::HoldsIfAny(_) | eng::Question::Value { .. }));
        let k = *waiting.iter().find(|k| !closed.contains_key(k) && eng::with_aux(**k, asks) == Some(true))?;
        let a = match closed.is_empty() {
            true => eng::aux_of(k)?,
            false => eng::bind_aux(k, class_order(q), &|n| closed.get(n, class_order(q)))?,
        };
        let eng::AuxOp::Ask(ask) = &a.op else { return None };
        crate::util::ghost_stats::count("own.asked_held");
        let answer = held_answer(ask, self.answer_ask(bag, q, state, &a.base, ask), class_order(q));
        // What it answers may come back round to `k` through what was stepped.
        let answer = answer.map(|v| closed.read_in(v, class_order(q)));
        Some((k, answer.map(|v| match v.passes_named().contains(&k) {
            true => {
                let name = state.name_pass();
                let v = eng::bind_names(&v, class_order(q), &|n| (n == k).then(|| InferredType::pending(name)));
                eng::defer_frame(name, v);
                InferredType::pending(name)
            }
            false => v,
        })))
    }

    fn answer_residual(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, t: &InferredType, askers: super::solver::engine::AnothersOwn) -> Result<Option<InferredType>, &'static str> {
        super::solver::engine::reading_row(|reading| self.answer_row(bag, q, state, t, askers, reading))
    }

    fn answer_row(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, t: &InferredType, mut askers: super::solver::engine::AnothersOwn, reading: &super::solver::engine::RowReading) -> Result<Option<InferredType>, &'static str> {
        use super::solver::engine as eng;
        // Only what the row names is read off the call. The row was read on a
        // free object: this call's, with what it holds.
        let args = q.keyed().args.passed_values();
        let receiver = args.object().or(q.keyed().receiver.as_ref()).cloned();
        let mut t = eng::instantiate(t, class_order(q), &|k| match k {
            0 => {
                q.read(super::Binders::RECEIVER);
                q.object();
                receiver.clone()
            }
            n => {
                q.arg(n as usize - 1);
                args.get(n as usize - 1).cloned()
            }
        });
        // A step whose operands the binders closed is the registry's, until
        // none is left: a read out of a class's slot asks its members, a call
        // on a closed receiver dispatches.
        //
        // A question the index answers nothing to is no answer, and so is
        // every step taken on it, as the registry's own reads give none on
        // a base that gave none: held apart (`nothing`) until no step is
        // left to take on it, then the answer is none if it is the whole
        // term, and the top inside a value.
        let mut nothing: Vec<u32> = Vec::new();
        // Whether what is written, or guarded, is any part of the value.
        let keeps = |op: &eng::AuxOp, base: &InferredType| match op {
            eng::AuxOp::When { holds, .. } => holds.may_hold(base),
            eng::AuxOp::Ask(_) => base.leaves_out(q),
            _ => super::mutation_extension::takes_writes(base),
        };
        // Whether a reading takes in the values nothing is known to keep: one
        // where no other step is left.
        let mut whole = false;
        // A loop a question of `waiting` is asked with, solved: one whose
        // system holds no question still to be answered and no frame open
        // above.
        let a_loop_asked_with = |state: &mut QueryState, waiting: &[u32]| -> Vec<(u32, InferredType)> {
            let mut asking = eng::Asking::default();
            for mut term in waiting.iter().filter_map(|k| eng::asked_with(*k)).flatten() {
                if asking.reached_from(&term) {
                    continue;
                }
                // Filling a send writes the tables: what was walked is stale.
                asking = Default::default();
                let inst = state.name_pass();
                if state.fill_sends(self, bag, inst, &mut term, q).is_err() || eng::holds_frame_open_above(inst, &term) || eng::holds_a_question(&term) {
                    continue;
                }
                match eng::solve_frame(inst, &term, class_order(q), eng::Untyped::Anything, &|k| state.goes_by(k)) {
                    Ok((_, solved)) if !solved.is_empty() => return solved.into_iter().map(|(k, v)| (k, v.unwrap_or_else(least))).collect(),
                    Ok(_) | Err(_) => {}
                }
            }
            Default::default()
        };
        'reading: loop {
            // A close the dispatch below ran may have solved and forgotten
            // unknowns `t` still names.
            t = match state.read_settled(ReducedValue::Type(t), q) {
                ReducedValue::Type(t) => t,
                ReducedValue::None | ReducedValue::Effects(_) => return Ok(None),
            };
            reading.holds(t.passes_named());
            let mut closed = Stepped::default();
            let mut none_now: Vec<u32> = Vec::new();
            // Operands first, and each equation once every name it holds
            // has a value, in one reading: a slot written hundreds of times
            // is a chain where each write's base holds every write before
            // it, and what it writes may read one of them. Read a name at a
            // time, each of those equations is joined again for each write.
            // Where none is ready (a loop through what a write is given, a
            // name another system closes), one whose base alone is goes
            // ahead.
            let mut waiting: Vec<u32> = if whole { askers.left_out(&t) } else { askers.wanted(&t, &super::QuerySet::default(), &|_| None, &keeps) };
            waiting.reverse();
            waiting.retain(|k| !nothing.contains(k));
            let in_place = q.context.is_some_and(|c| c.file.is_some());
            let calls_what_it_asks_on = |k: u32| eng::with_aux(k, |a| matches!(&a.op, eng::AuxOp::Ask(ask) if matches!(ask.question, eng::Question::Value { .. }))) == Some(true);
            // Once a question was asked with what is not known yet (below):
            // what the loops still to be solved read. One answered, they are
            // looked at again before another question is asked.
            let mut held: Option<super::QuerySet<u32>> = None;
            // Every unknown this reading holds, and those of them only what
            // was stepped brought: `None` until some did.
            let mut known: Option<super::QuerySet<u32>> = None;
            let mut brought: Vec<u32> = Vec::new();
            let mut turn = Turns::of(waiting);
            // A call reaching a frame open above is that frame's to solve; one
            // freed of it by a step of this reading is seen by the next.
            let mut open_above = eng::OpenAbove::default();
            loop {
                loop {
                    let Some(k) = turn.next(&mut closed, &none_now) else {
                        // What was stepped may name unknowns this reading does not
                        // hold yet: they are operands of the rest. Read afresh for
                        // them, a slot of a thousand writes, each of which a call
                        // answers, is looked over once for each.
                        let new = closed.taken_since_last();
                        let mut more: Vec<u32> = Vec::new();
                        if !new.is_empty() {
                            let known = known.get_or_insert_with(|| turn.all.iter().copied().collect());
                            for k in new {
                                let now = closed.settle(k, class_order(q), |v| state.settle_in_hand(v, class_order(q)));
                                let from = more.len();
                                more.extend(askers.wanted(&now, known, &|n| closed.get(n, class_order(q)), &keeps));
                                more[from..].reverse();
                                known.extend(&more[from..]);
                            }
                            more.retain(|k| !nothing.contains(k));
                            reading.holds(t.passes_named().into_iter().chain(closed.names()).collect());
                        }
                        if !more.is_empty() {
                            brought.extend(&more);
                            turn.operands(more);
                            open_above = eng::OpenAbove::default();
                            continue;
                        }
                        // The answer freed what it could, and the next such
                        // question is asked from the same reading: a sub that
                        // calls itself on N lines is looked over once.
                        let Some(loops) = held.as_ref().filter(|_| none_now.is_empty()) else { break };
                        let Some((k, v)) = self.ask_held(bag, q, state, &turn.all, &closed) else { break };
                        let Some(v) = v else {
                            none_now.push(k);
                            break;
                        };
                        closed.insert(k, v, class_order(q));
                        if loops.contains(&k) {
                            held = None;
                        }
                        open_above = eng::OpenAbove::default();
                        continue;
                    };
                    let by_base = turn.by_base;
                    // A value written into what keeps none of it leaves that as it
                    // was, whatever the value.
                    // So is a stated type that leaves nothing out, whatever
                    // would fill it in.
                    let left_as = eng::with_aux(k, |a| {
                        let filled = match &a.op {
                            eng::AuxOp::Ask(ask) => ask.filled(),
                            _ => None,
                        };
                        let base = match filled.unwrap_or(&a.base) {
                            InferredType::Pending { pass } => &closed.get(*pass, class_order(q))?,
                            base => base,
                        };
                        match &a.op {
                            op @ (eng::AuxOp::Extend { .. } | eng::AuxOp::When { .. } | eng::AuxOp::Ask(_)) if !base.passes_named().is_empty() || keeps(op, base) => None,
                            eng::AuxOp::Extend { .. } => Some(base.clone()),
                            eng::AuxOp::Ask(_) if filled.is_some() => Some(base.clone()),
                            eng::AuxOp::When { .. } => Some(InferredType::Never),
                            _ => None,
                        }
                    });
                    if let Some(Some(v)) = left_as {
                        closed.insert(k, v, class_order(q));
                        continue;
                    }
                    // What the front of a list alone says waits for nothing behind it.
                    if let Some(v) = eng::told_by_front(k) {
                        closed.insert(k, v, class_order(q));
                        continue;
                    }
                    // Most wait for another: only one ready to be stepped is
                    // taken out of the tables.
                    let ready = eng::with_aux(k, |a| {
                        let on_nothing = matches!(&a.base, InferredType::Pending { pass } if nothing.contains(pass));
                        if on_nothing && !matches!(&a.op, eng::AuxOp::Ask(ask) if !ask.on_receiver) {
                            return Err(());
                        }
                        // What a made object holds is looked at once its class
                        // is known: another of its classes may replace it.
                        let awaited = eng::settles_by(a, by_base);
                        if !by_base && a.base.passes_named().iter().all(|n| closed.contains_key(n)) {
                            turn.on_base.push(k);
                        }
                        let ready = awaited.iter().all(|n| closed.contains_key(n)) && !(matches!(a.op, eng::AuxOp::Send(_)) && open_above.reached_from(k));
                        Ok(ready.then(|| a.clone()))
                    });
                    let mut a = match ready {
                        Some(Ok(Some(a))) => a,
                        Some(Ok(None)) | None => continue,
                        Some(Err(())) => {
                            none_now.push(k);
                            continue;
                        }
                    };
                    if !closed.is_empty() {
                        let Some(now) = eng::bind_aux(k, class_order(q), &|n| closed.get(n, class_order(q))) else { continue };
                        a = now;
                        // A value put in may hold a name of its own.
                        if !a.base.passes_named().is_empty() {
                            continue;
                        }
                    }
                    let v = match &a.op {
                        // A `defined` term is the solver's: the value once
                        // defined. The registry's step may answer none on
                        // a value never unset, as no evidence beside the
                        // witnesses of the place it reads, which a term has
                        // none of.
                        eng::AuxOp::Project(ProjectionStep::Defined(_)) => a.base.without_undef().unwrap_or(InferredType::Never),
                        eng::AuxOp::Project(step) => self.read_step(bag, q, state, a.base.clone(), step).unwrap_or(InferredType::Unknown),
                        eng::AuxOp::Member(read) => self.read_step(bag, q, state, a.base.clone(), &read.step).unwrap_or(InferredType::Unknown),
                        eng::AuxOp::Blessed(of) => self.object_made(q, a.base.clone(), of.made.clone()),
                        eng::AuxOp::When { holds, value } => match holds.may_hold(&a.base) {
                            true => value.clone(),
                            false => InferredType::Never,
                        },
                        // The registry's write, as a read that saw the base
                        // closed lays it: a value still held goes in by its
                        // name (`extend_in_place` mints the aux it needs).
                        eng::AuxOp::Extend { hops, value, how } => {
                            let mut shape = a.base.clone();
                            if super::mutation_extension::takes_writes(&shape) {
                                super::mutation_extension::extend_in_place_typing(&mut shape, hops, value.as_ref(), *how, class_order(q), Some(&mut |l| self.force_lazy(bag, q.context, state, l)));
                            }
                            shape
                        }
                        eng::AuxOp::Settled(on) => {
                            let receiver = InferredType::ClassName(crate::model::file_analysis::ObjectOf::or_below(&on.own));
                            settle_on(a.base.clone(), &receiver, &on.object, &on.args, class_order(q))
                        }
                        eng::AuxOp::Opened { by } => self.opened_by(bag, q, state, a.base.clone(), by.clone()),
                        eng::AuxOp::Send(call) if call.fills_in(bag) && call.args.iter().chain(&call.otherwise).all(|a| a.passes_named().is_empty()) => {
                            // Its receiver in hand, it is the call as a body
                            // read in place asks it: one that comes back
                            // round to a body being walked shares that
                            // body's round call (`answer_round`), where a
                            // system of its own would walk it once for each
                            // value the calls pass.
                            // One nothing answers was called all the same, so
                            // it may be any value.
                            if let Some(rest) = &call.otherwise {
                                self.operand_gives(bag, q, state, call.site, &call.callee, &a.base, call.args.clone(), call.passes, call.demand, rest.clone())
                            } else {
                                self.dispatch_on_each(bag, q, state, call.site, &call.callee, Some(a.base.clone()), call.args.clone(), call.passes, call.demand).unwrap_or(InferredType::Unknown)
                            }
                        }
                        eng::AuxOp::Ask(ask) if ask.args.iter().chain(&ask.otherwise).all(|a| a.passes_named().is_empty()) => {
                            match held_answer(ask, self.answer_ask(bag, q, state, &a.base, ask), class_order(q)) {
                                Some(v) => v,
                                None => {
                                    none_now.push(k);
                                    continue;
                                }
                            }
                        }
                        // One that lays no write is its base by a shorter
                        // name (`one_past_few`).
                        eng::AuxOp::Relay { writes } if writes.is_empty() => a.base.clone(),
                        // A slot's writes run in any order and any number of
                        // times: what they leave is the solver's to say, and
                        // with every value in hand they are a system alone.
                        eng::AuxOp::Relay { writes } if writes.iter().filter_map(|(_, v)| v.as_ref()).all(|v| v.passes_named().is_empty()) => {
                            match eng::solve_frame(state.name_pass(), &InferredType::pending(k), class_order(q), eng::Untyped::Anything, &|k| state.goes_by(k)) {
                                Ok((laid, _)) => laid.unwrap_or_else(least),
                                Err(_) => continue,
                            }
                        }
                        eng::AuxOp::Reference { hash } => reference_to(&a.base, *hash, class_order(q)),
                        // Something it is given is still held. Every
                        // operation is listed: one left out here never
                        // closes, and nor does anything that reads it, so
                        // each reader of the row solves them all over.
                        eng::AuxOp::Send(_) | eng::AuxOp::Ask(_) | eng::AuxOp::Relay { .. } => continue,
                    };
                    // A step that reads back the unknown itself (an `Extend`
                    // whose value is still held interns to its own aux) has
                    // taken nothing. It waits for what it holds, as an unknown
                    // whose base is held does.
                    closed.insert(k, v, class_order(q));
                }
                if closed.is_empty() && none_now.is_empty() && !std::mem::replace(&mut whole, true) {
                    continue 'reading;
                }
                whole = false;
                // A question asked of a loop's value waits for the loop, which
                // turns on no question of its own. In place only a call of that
                // value does: every other question can be asked of the unknown.
                // A loop that reaches a frame open above is that frame's to solve.
                let mut waits_above = eng::OpenAbove::default();
                let mut of_a_loop = |k: u32| {
                    let Some(terms) = eng::asked_with(k) else { return false };
                    terms.iter().flat_map(|t| t.passes_named()).all(|n| !waits_above.reached_from(n))
                };
                let of: Vec<u32> = match closed.is_empty() && none_now.is_empty() {
                    true => turn.all.iter().copied().filter(|k| (!in_place || calls_what_it_asks_on(*k)) && of_a_loop(*k)).collect(),
                    false => Vec::new(),
                };
                if !of.is_empty() {
                    for (k, v) in a_loop_asked_with(state, &of) {
                        closed.insert(k, v, class_order(q));
                    }
                }
                // What a question is asked with is a loop's that comes back
                // round through the question: it is asked for the unknown itself,
                // as the call read in place asks it.
                if closed.is_empty() && none_now.is_empty() {
                    match self.ask_held(bag, q, state, &turn.all, &closed) {
                        None => {}
                        Some((k, None)) => none_now.push(k),
                        Some((k, Some(v))) => {
                            closed.insert(k, v, class_order(q));
                            // A loop that waited for this answer may close now.
                            let asked_with: Vec<InferredType> = of.iter().filter_map(|k| eng::asked_with(*k)).flatten().collect();
                            let loops: super::QuerySet<u32> = eng::aux_reached_from(&asked_with).into_iter().collect();
                            if !loops.contains(&k) {
                                held = Some(loops);
                                continue;
                            }
                        }
                    }
                }
                break;
            }
            let more_nothing = !none_now.is_empty();
            nothing.extend(none_now);
            if more_nothing && closed.is_empty() {
                continue;
            }
            if closed.is_empty() && !nothing.is_empty() {
                // An arm that answers nothing may be any value, so it joins
                // as the top (closed below), as the fold of a sub's returns
                // joins one: `return () unless $d; return other($d)` may
                // hand back more than the empty list. Beside undef alone it
                // leaves no answer, there as here: the undef is no proof the
                // value is undef. Inside another unknown's equation it is
                // the top too, or a loop whose base is an exit that answered
                // nothing would read as no value at all.
                let is_nothing = |x: &InferredType| matches!(x, InferredType::Pending { pass } if nothing.contains(pass));
                let without_nothing = match &t {
                    InferredType::Union(arms) if arms.iter().any(is_nothing) && arms.iter().all(|a| is_nothing(a) || a.is_undef()) => {
                        arms.iter().find(|a| is_nothing(a)).cloned()
                    }
                    InferredType::Optional(inner) if is_nothing(inner) => Some((**inner).clone()),
                    InferredType::Hopefully(inner) if is_nothing(inner) => Some((**inner).clone()),
                    _ => None,
                };
                t = without_nothing.unwrap_or(t);
            }
            if closed.is_empty() {
                if matches!(&t, InferredType::Pending { pass } if nothing.contains(pass)) {
                    state.solved(nothing.iter().map(|k| (*k, None)).collect(), &Closing::of(q));
                    return Ok(None);
                }
                if nothing.is_empty() {
                    break;
                }
                for k in std::mem::take(&mut nothing) {
                    closed.insert(k, InferredType::Unknown, class_order(q));
                }
            }
            let mut lo = askers.left_out(&t);
            // What only a value just put in names.
            lo.extend(brought.into_iter().filter(|k| !closed.contains_key(k)));
            lo.sort_unstable();
            lo.dedup();
            let closed = closed.into_values(class_order(q));
            t = eng::bind_names_in(&t, lo, class_order(q), &|n| closed.get(&n).cloned());
            reading.holds(t.passes_named());
            // Closed as a solved system's unknowns are: an answer the
            // dispatch above remembered while one was live reads its value.
            let mut closed: Vec<_> = closed.into_iter().map(|(k, v)| (k, Some(v))).collect();
            closed.sort_unstable_by_key(|(k, _)| *k);
            state.solved(closed, &Closing::of(q));
        }
        if eng::reaches_unknown(&t) {
            // A system holding a frame open above it is one of that frame's,
            // as a body holding it is: its unknowns stay live, and that
            // frame's system fills and solves them when it closes. A round
            // call's is one whatever it holds.
            if state.waits_with(q).is_some() {
                crate::util::ghost_stats::count("stored.answer_held_open");
                return Ok(Some(t));
            }
            let inst = state.name_pass();
            let open_above = match state.fill_sends(self, bag, inst, &mut t, q) {
                Ok(()) => eng::holds_frame_open_above(inst, &t),
                Err(SendGap::Open) => true,
                Err(SendGap::Why(w)) => return Err(w),
            };
            t = match state.read_settled(ReducedValue::Type(t), q) {
                ReducedValue::Type(t) => t,
                ReducedValue::None | ReducedValue::Effects(_) => return Ok(None),
            };
            if open_above {
                crate::util::ghost_stats::count("stored.answer_held_open");
                return Ok(Some(t));
            }
            let (_, auxes) = eng::solve_frame(inst, &t, super::reducers::class_order(q), eng::Untyped::Anything, &|k| state.goes_by(k)).map_err(|e| match e {
                eng::Unspelled::Foreign(_) => "solve_foreign",
                eng::Unspelled::Refused(_) => "solve_refused",
                eng::Unspelled::Lazy(_) | eng::Unspelled::Spent => "solve_spent",
            })?;
            // A frame set aside into this system is spelled as every answer
            // is, and closed like every unknown the system solved: other
            // equations and remembered answers hold it too.
            let auxes: Vec<_> = auxes.into_iter().map(|(k, v)| (k, if eng::is_aux(k) { v } else { v.map(|v| canonical(&v, q)) })).collect();
            let by: super::QueryMap<_, _> = auxes.iter().cloned().collect();
            state.solved(auxes, &Closing::of(q));
            // The solver's no value is the bottom.
            let mut sub = |n: &InferredType| match n {
                InferredType::Pending { pass } => by.get(pass).map(|v| v.clone().unwrap_or(InferredType::Never)),
                _ => None,
            };
            t = t.rewrite_marked(NodeMark::Pass, class_order(q), &mut |_| None, &mut sub).unwrap_or(t);
        }
        Ok(Some(self.force_all(bag, q.context, state, t)))
    }

    pub(super) fn read_step(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, base: InferredType, step: &ProjectionStep) -> Option<InferredType> {
        if let ProjectionStep::Lookup(by) = step {
            return self.looked_up(bag, q, state, base, *by);
        }
        // What a test leaves of a value still being solved is the solver's to
        // say once it has the value: read now, the test is lost.
        let waits = match step {
            ProjectionStep::Every(_) => super::solver::engine::holds_unsolved(&base),
            ProjectionStep::Compared(_) => super::solver::engine::may_be_unsolved(&base) && super::solver::engine::holds_unsolved(&base),
            _ => false,
        };
        if waits {
            return Some(super::solver::engine::mint_aux(base, super::solver::engine::AuxOp::read(step.clone())));
        }
        // A key or member read out of an object nothing names yet is a slot
        // of the class whose callable reads it, should it be one of those.
        let written = match step {
            ProjectionStep::HashKey(_) | ProjectionStep::ValueHop { .. } if super::solver::engine::may_be_unsolved(&base) => {
                let class = q.context.filter(|ctx| ctx.index.row_of().is_some()).and_then(|ctx| {
                    let callable = q.keyed().args.bound_in(bag)?;
                    ctx.symbols.get(callable.0 as usize)?.package.clone()
                });
                class.and_then(|class| {
                    let slots: Vec<WitnessAttachment> = match step {
                        ProjectionStep::HashKey(k) => vec![WitnessAttachment::holds_of(class.clone(), super::reducers::member_spaces(q).values, k.clone())],
                        ProjectionStep::ValueHop { member, spaces } => spaces.in_order().into_iter().map(|space| WitnessAttachment::holds_of(class.clone(), space, member.clone())).collect(),
                        _ => Vec::new(),
                    };
                    slots.iter().find_map(|slot| self.written_as_called(bag, q, state, slot)).map(|w| written_on(base.clone(), &class, w))
                })
            }
            _ => None,
        };
        let read = self.read_step_of(bag, q, state, base, step);
        match (read, written) {
            (Some(r), Some(w)) => Some(crate::model::file_analysis::join(&r, &w, class_order(q))),
            (r, _) => r,
        }
    }

    /// `ProjectionStep::Lookup` of the pair `base`: each text the key may be is
    /// the read of that part, asked of a class's members as a written key is;
    /// any other key reads any part, as the solver does (`Core::looked_up`).
    fn looked_up(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, base: InferredType, by: crate::solver::graph::LookupBy) -> Option<InferredType> {
        let step = ProjectionStep::Lookup(by);
        let waits = super::solver::engine::holds_unsolved(&base);
        // Known texts name the parts, however much of the container is known:
        // each is a read that asks the container's classes once it has them.
        let named = base.container_and_texts().and_then(|(held, texts)| {
            Some((held, texts?.iter().map(|t| ProjectionStep::at_text(by, t)).collect::<Option<Vec<_>>>()?))
        });
        let Some((held, steps)) = named else {
            // TODO(held-key-asks-no-class): a key still held may turn out to
            // be texts, and the solver then reads an object's part as
            // anything, where a key closed first asks its class. Met in none
            // of the core files. Rule: a case per text the key may be.
            return match waits {
                true => Some(super::solver::engine::mint_aux(base, super::solver::engine::AuxOp::read(step))),
                false => super::solver::engine::read_closed(&base, &step, class_order(q)),
            };
        };
        let parts = steps.iter().map(|s| self.read_step(bag, q, state, held.clone(), s)).collect();
        InferredType::joined_answers(parts, class_order(q))
    }

    fn read_step_of(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, base_raw: InferredType, step: &ProjectionStep) -> Option<InferredType> {
                let base_ty = top_where_not_held(base_raw.clone(), class_order(q));
                let project = |t: &InferredType, state: &mut QueryState| -> Option<InferredType> {
                    // A read out of a value held by name (a frame
                    // still being solved) is a term the solver
                    // applies, never a value guessed now: an aux
                    // unknown, or the top where the solver has no
                    // form for the step.
                    // A `ref`/`blessed` string builds the object
                    // of the class it names.
                    // `ref R` of a value the solver holds by name
                    // names the class `R` will be: the object is
                    // `Constructed(R)`, a term of its system.
                    //
                    // Another file's string has its operand there, so what
                    // it names is not known here.
                    let operand_of = match (step, t) {
                        (ProjectionStep::Constructed, InferredType::RefTagOf { names: None, of: Some(of), site, .. }) => bag.here(*of).zip(bag.here(*site)),
                        _ => None,
                    };
                    if let Some((of, at)) = operand_of {
                        let of = WitnessAttachment::Expr(of);
                        let of_q = q.derive(&of).at(Some(super::ReadPoint::position(at.start))).uncounted();
                        let operand = self.query_rec(bag, &of_q, state).handed_on();
                        match operand {
                            Some(n) if !n.receiver_arms().is_empty() && n.receiver_arms().iter().all(|a| a.without_hope().is_pending()) => {
                                return n.join_over_arms(class_order(q), |a| Some(super::solver::engine::mint_aux(a.clone(), super::solver::engine::AuxOp::Project(step.clone()))));
                            }
                            // Held when the tag was minted, closed now (the
                            // caller's binders reached it): the class the
                            // tag spells is read as minting reads it.
                            Some(n) => {
                                let mut named = t.clone();
                                if let InferredType::RefTagOf { names, via, site, subject, .. } = &mut named {
                                    if let InferredType::RefTagOf { names: n_names, .. } = n.ref_tag(*via, *site, subject.clone(), class_order(q)) {
                                        *names = n_names;
                                    }
                                }
                                return Some(named.new_object().unwrap_or(InferredType::Unknown));
                            }
                            None => {}
                        }
                    }
                    if matches!(t.without_hope(), crate::model::file_analysis::InferredType::Pending { pass } if super::solver::engine::solves(*pass))
                        && t.without_hope().is_pending()
                    {
                        return Some(match step.waits_for_its_base() {
                            true => super::solver::engine::mint_aux(t.clone(), super::solver::engine::AuxOp::read(step.clone())),
                            false => {
                                crate::util::ghost_stats::count("solver.aux.unmodelled_step");
                                crate::model::file_analysis::InferredType::Unknown
                            }
                        });
                    }
                    match step {
                        ProjectionStep::HashKey(k) => {
                            t.key_value(k).flatten().or_else(|| {
                                // Where a list is a map, its
                                // positions are its keys, a string's
                                // letters among them.
                                let order = class_order(q);
                                if let Some(i) = crate::solver::graph::place_in_list(k).filter(|_| t.without_hope().is_string()) {
                                    return t.element(i.min(i32::MAX as u64) as i32, order);
                                }
                                let InferredType::Sequence(seq) = t.without_hope() else { return None };
                                if !order.holds(crate::model::file_analysis::Subsumption::ListIntoMap) {
                                    return None;
                                }
                                let keyed = seq.as_keyed(order);
                                let keyed = if matches!(t, InferredType::Hopefully(_)) { InferredType::hoped(keyed) } else { keyed };
                                keyed.key_value(k).flatten()
                            }).or_else(|| {
                                // Class-typed base: the structural
                                // literal can't answer, but a typed
                                // slot WRITE can — `Member{class,
                                // key, Holds}`, local or (via the arm in
                                // query_rec_body) cross-file and up
                                // the ancestry. The read drills
                                // through the registry, never a
                                // baked value.
                                // The slot is each class's to say, of an
                                // object that is of several at once.
                                let owners: Vec<&str> = t.facts().iter().map(|f| f.class_name()).collect::<Option<_>>()?;
                                // A slot is open until the whole
                                // program vouches for every writer, so
                                // the read is what the writes seen hold
                                // AND `…`. Opening only when nothing
                                // answered made the read depend on
                                // whether a self-fed slot was still
                                // pending (closed) or settled to
                                // nothing (open): not monotone.
                                let mut held = vec![InferredType::Unknown];
                                for owner in owners {
                                    let att = WitnessAttachment::holds_of(owner.to_string(), super::reducers::member_spaces(q).values, k.clone());
                                    let sub_q = q.derive(&att)
                                        .uncounted();
                                    held.extend(self.query_rec(bag, &sub_q, state).handed_on());
                                }
                                crate::model::file_analysis::join_all(&held, class_order(q))
                            })
                        }
                        ProjectionStep::ArrayIndex(i) => t.element(*i, class_order(q)),
                        ProjectionStep::Tail(n) => Some(t.values(class_order(q)).tail(*n as usize, class_order(q)).into_value()),
                        ProjectionStep::Slot(n) => t.slot(*n, class_order(q)),
                        ProjectionStep::Splice => Some(t.splice(class_order(q))),
                        ProjectionStep::Values { .. } => Some(t.values(class_order(q)).into_value()),
                        ProjectionStep::Deref { hash } => t.dereferenced(*hash),
                        // Each arm is a value the base may be once
                        // set, so the arm distribution below IS the
                        // strip: the null is no arm.
                        ProjectionStep::Defined(_) => Some(t.clone()),
                        ProjectionStep::Admits(by) => Some(t.used(*by, class_order(q))),
                        ProjectionStep::ConstrainedInner => t.constrained_inner().cloned(),
                        ProjectionStep::Named => Some(t.clone()),
                        ProjectionStep::Constructed => Some(t.clone().new_object().unwrap_or(InferredType::Unknown)),
                        ProjectionStep::Invocant => Some(t.clone().into_invocant()),
                        ProjectionStep::RefTag { via, site, subject } => Some(t.ref_tag(*via, *site, subject.clone(), class_order(q))),
                        ProjectionStep::List(op) => Some(list_made(t, *op, class_order(q))),
                        ProjectionStep::ListElement { at, every } => t.listed_element(*at, *every, class_order(q)),
                        // Built whole by `InferredType::listed`; read here
                        // only as a system's term is filled in.
                        ProjectionStep::Entries { form, .. } => Some(entries_listed(t, step, *form, class_order(q))),
                        ProjectionStep::Every(_) | ProjectionStep::Compared(_) => Some(super::solver::engine::read_closed(t, step, class_order(q)).unwrap_or_else(|| t.clone())),
                        ProjectionStep::Lookup(by) => self.looked_up(bag, q, state, t.clone(), *by),
                        ProjectionStep::Element => t
                            .any_element(class_order(q))
                            .or_else(|| self.iterated(bag, q, state, t, IteratedPart::Element)),
                        ProjectionStep::Key => t
                            .any_key(class_order(q))
                            .or_else(|| self.iterated(bag, q, state, t, IteratedPart::Key)),
                        ProjectionStep::ElementOrKey => t
                            .any_entry(class_order(q))
                            .or_else(|| self.iterated(bag, q, state, t, IteratedPart::Element)),
                        ProjectionStep::ValueHop { member, spaces } => {
                            // A value read asks what the member HOLDS,
                            // so a same-named callable's return never
                            // answers it (a call is an `Invoke`). It
                            // asks each namespace its site may land in,
                            // the legal ones first over the whole MRO
                            // and the illegal ones only when none
                            // answers, so the member it reads is the
                            // one resolution picks. The base type IS
                            // the receiver, so a slot typed by the
                            // class's template parameters substitutes
                            // the base's arguments.
                            let targets = looks_in(q, t);
                            // The first namespace holding the member
                            // answers, typed or not: an untyped legal
                            // member is still the one the read
                            // reaches, and its `Unknown` flows.
                            let places = spaces.in_order().into_iter().flat_map(|space| targets.iter().map(move |on| (space, on)));
                            state.first_answering(places, |state, (space, on)| {
                                let att = WitnessAttachment::holds_of(on.class.clone(), space, member.clone());
                                let on = Some(on.receiver.clone());
                                let sub_q = q.derive(&att)
                                    .uncounted()
                                    .with_receiver(self_receiver(on.clone(), q.context));
                                {
                                    self.query_rec(bag, &sub_q, state).handed_on().map(|u| settle_self(state, u, sub_q.keyed().receiver.as_ref(), on.as_ref(), None, &[], class_order(q)))
                                }
                            })
                        }
                    }
                };
                // A part of a value an unknown names anywhere is a term of
                // that unknown's system: read here arm by arm, what the
                // solver's read adds for the whole value (an open list's any
                // element) would turn on which arms are settled by now.
                let part_step = step.reads_a_part() || matches!(step, ProjectionStep::List(_) | ProjectionStep::Entries { .. } | ProjectionStep::Every(_));
                if step.waits_for_its_base() && part_step && super::solver::engine::holds_unsolved(&base_ty) {
                    return Some(super::solver::engine::mint_aux(base_ty.clone(), super::solver::engine::AuxOp::read(step.clone())));
                }
                // A part of a value no unknown names is the solver's to
                // read; what a class holds is its members' to say.
                if step.solver_reads() && step.reads_a_part() {
                    if let Some(read) = super::solver::engine::read_closed(&base_ty, step, class_order(q)) {
                        let members = match step.asks_the_class() {
                            // An object sure of the part answers for it.
                            true => super::solver::engine::untold(&base_ty, step, class_order(q)).join_over_arms(class_order(q), |t| t.is_object().then(|| project(t, state).or_else(|| step.class_untold())).flatten()),
                            false => None,
                        };
                        return Some(match members {
                            Some(m) => crate::model::file_analysis::join(&read, &m, class_order(q)),
                            None => read,
                        });
                    }
                }
                // The base projects on each value it may be.
                let projected = match step {
                    // No value of the base is defined, so no value
                    // reaches past the guard: the arm never runs.
                    ProjectionStep::Defined(_) if base_ty.defined_part().is_none() => Some(crate::model::file_analysis::InferredType::Never),
                    // A value still held by name is stripped by the
                    // solver once it is known (an aux term): kept
                    // whole here, the strip is lost when the name
                    // reads `Optional`, and which frame was solved
                    // first decides the answer.
                    ProjectionStep::Defined(_) if base_ty.receiver_arms().iter().any(|a| a.without_hope().is_pending()) => {
                        let arms = base_ty.join_over_arms(class_order(q), |t| match t.defined_part() {
                            None => None,
                            Some(_) => project(t, state),
                        });
                        match base_ty.is_open() {
                            true => arms.map(|t| crate::model::file_analysis::join(&t, &crate::model::file_analysis::InferredType::Unknown, class_order(q))),
                            false => arms,
                        }
                    }
                    ProjectionStep::Defined(unstripped) if (match unstripped {
                        super::Unstripped::Silent => true,
                        super::Unstripped::Typed => !base_ty.is_known(),
                        super::Unstripped::Itself => false,
                    })
                        && !base_ty.may_be_absent()
                        && !matches!(&base_ty, crate::model::file_analysis::InferredType::Open(known, _) if known.may_be_absent()) => None,
                    // A value read whole is the value: one that holds
                    // itself keeps its binder.
                    ProjectionStep::Defined(_) if !base_ty.may_be_absent() && !base_ty.is_open() => Some(base_raw),
                    // The arm distribution below would drop the `…`.
                    ProjectionStep::Defined(_) if base_ty.is_open() => base_ty.without_undef(),
                    // A use's meet reads the whole value, its `…`
                    // included; an arm the solver still holds meets
                    // there, as an aux term.
                    ProjectionStep::Admits(by) => Some(base_ty.used_by(*by, class_order(q), &mut |t| {
                        project(t, state).unwrap_or(crate::model::file_analysis::InferredType::Unknown)
                    })),
                    // What a constraint admits is a proof, and a
                    // value that may be no constraint proves nothing.
                    ProjectionStep::ConstrainedInner => {
                        base_ty.join_over_every_arm(class_order(q), |t| project(t, state))
                    }
                    // Each arm builds its own object; a value nothing
                    // types may name any class, so builds the top.
                    // The string reads the whole value: it spells a
                    // class only where the value is one class.
                    ProjectionStep::RefTag { via, site, subject } => Some(base_ty.ref_tag(*via, *site, subject.clone(), class_order(q))),
                    // A list op reads the whole value, as its literal
                    // does.
                    ProjectionStep::List(op) => Some(list_made(&base_ty, *op, class_order(q))),
                    ProjectionStep::Entries { form, .. } => Some(entries_listed(&base_ty, step, *form, class_order(q))),
                    ProjectionStep::Every(_) | ProjectionStep::Compared(_) => Some(super::solver::engine::read_closed(&base_ty, step, class_order(q)).unwrap_or_else(|| base_ty.clone())),
                    // A string names a container out of sight; every other
                    // arm is itself.
                    ProjectionStep::Named => Some(base_ty.named_container(class_order(q)).unwrap_or(base_raw)),
                    ProjectionStep::Invocant => Some(invocant_where_not_held(base_raw, class_order(q))),
                    ProjectionStep::Constructed => match base_ty.is_open() {
                        true => base_ty
                            .join_over_arms(class_order(q), |t| project(t, state))
                            .map(|t| crate::model::file_analysis::join(&t, &crate::model::file_analysis::InferredType::Unknown, class_order(q))),
                        false => base_ty.join_over_arms(class_order(q), |t| project(t, state)),
                    },
                    // An open base may be a value nothing names, and
                    // so may what any read of it gives: `X | …` drills
                    // to `X.k | …`, never to a closed `X.k`.
                    // So may an arm that holds the part read with
                    // nothing typing it: the other arms' answers
                    // are not the whole of what the read gives.
                    _ => {
                        let mut unseen = base_ty.is_open();
                        let mut missing = false;
                        let joined = base_ty.join_over_arms(class_order(q), |t| {
                            // A key a closed hash lacks, an index past an
                            // exact list: the part may be missing, which is
                            // a fact about the read whatever the other arms
                            // hold, as the solver reads it (`Parts::hope`).
                            if step.finds_nothing_in(t) {
                                missing = true;
                                return None;
                            }
                            let part = project(t, state);
                            unseen |= part.is_none() && step.lands_untyped(t, class_order(q));
                            // A part of a value code out of sight
                            // may write is open to it as well.
                            match step.reads_a_part() && t.open_to_unseen_writes() {
                                true => part.map(|p| super::read_from_store(p, class_order(q))),
                                false => part,
                            }
                        });
                        // What the read cannot see may be missing
                        // too: `~Top` is the top of a part read.
                        let top = crate::model::file_analysis::InferredType::hoped(crate::model::file_analysis::InferredType::Unknown);
                        let joined = match (joined, missing) {
                            (Some(t), true) => Some(crate::model::file_analysis::InferredType::hoped(t)),
                            // Missing in every arm that is seen: no value, the
                            // absence itself (undef only once it is stored).
                            (None, true) => Some(crate::model::file_analysis::InferredType::hoped(crate::model::file_analysis::InferredType::Never)),
                            (t, false) => t,
                        };
                        match (joined, unseen) {
                            (Some(t), true) => Some(crate::model::file_analysis::join(&t, &top, class_order(q))),
                            // Every arm unseen: the read may give
                            // anything, as the solver reads it.
                            (None, true) => Some(crate::model::file_analysis::InferredType::Unknown),
                            (t, false) => t,
                        }
                    }
                };
                // An rvalue deref of a value that may hold no
                // reference reads the empty container there too
                // (the arms above see only the defined part). A
                // defined part nothing types derefs to anything, so
                // the empty container never answers for it alone.
                let projected = match step {
                    ProjectionStep::Deref { hash } if base_ty.may_be_absent() => {
                        let empty = crate::model::file_analysis::InferredType::empty_container(*hash, crate::model::file_analysis::ListForm::Values);
                        let present = match projected {
                            None if base_ty.receiver_is_open() => Some(crate::model::file_analysis::InferredType::Unknown),
                            p => p,
                        };
                        Some(match present {
                            Some(t) => crate::model::file_analysis::join(&t, &empty, class_order(q)),
                            None => empty,
                        })
                    }
                    _ => projected,
                };
                projected
    }
}

/// What asks an index for `att`: a call when it is a callable's return, else
/// the read itself.
fn question_of(att: &WitnessAttachment, q: &ReducerQuery) -> super::solver::engine::Question {
    match att {
        // Asked with no receiver it was called as a function
        // (`Foo::bar($x)`), which passes none.
        WitnessAttachment::Member { owner, name, aspect: MemberAspect::Returns, .. } => {
            super::solver::engine::Question::Call(match q.receiver() {
                Some(_) => super::Callee::Method { name: name.clone(), lookup: super::Lookup::Named(owner.clone()), constructs: false, beside: false },
                None => super::Callee::Package { package: owner.clone(), name: name.clone(), over: None },
            })
        }
        att => super::solver::engine::Question::Read(att.clone()),
    }
}

/// What a held question comes to, given what the index `answer`s: a slot's is
/// a rung over the file's own value, as where the file is read, and a call's
/// stands in for the value it is asked over.
fn held_answer(ask: &super::solver::engine::AskCall, answer: Option<InferredType>, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<InferredType> {
    let Some(own) = &ask.otherwise else { return answer };
    match (answer, &ask.question) {
        (None, _) => Some(own.clone()),
        (Some(t), super::solver::engine::Question::Read(_)) => {
            beside_open(Some(&ReducedValue::Type(own.clone())), ReducedValue::Type(t), order).as_type().cloned()
        }
        (t, _) => t,
    }
}

/// `question` held for `q`'s receiver, arguments and demand.
fn hold_asked(question: super::solver::engine::Question, q: &ReducerQuery, otherwise: Option<InferredType>) -> InferredType {
    let demand = super::reducers::Handed { demand: q.keyed().demand, forwarded: true };
    hold_exit(q, question, q.receiver().clone(), q.args().passed_values(), q.arity_hint(), demand, otherwise)
}

/// The copy the index holds of a bag's file, which the bag names by the path
/// it is registered under.
fn indexed_copy(idx: &dyn crate::model::file_analysis::CrossFileLookup, file: &std::path::Path) -> Option<std::sync::Arc<crate::model::file_analysis::CachedModule>> {
    idx.cached_by_path(&crate::util::canonical_path::CanonicalPath::from_stored(file.to_path_buf()))
}

/// The subs of this file the member `att` names.
fn subs_named<'b>(bag: &'b WitnessBag, att: &WitnessAttachment) -> impl Iterator<Item = SymbolId> + 'b {
    bag.for_attachment(att).into_iter().filter_map(|w| match &w.payload {
        WitnessPayload::Edge(WitnessAttachment::Symbol(s)) => Some(*s),
        _ => None,
    })
}

/// `att` where it names the sub `sid` and no other.
fn named_by(bag: &WitnessBag, sid: SymbolId, att: WitnessAttachment) -> Option<WitnessAttachment> {
    let mut subs = subs_named(bag, &att);
    let sole = subs.next() == Some(sid) && subs.all(|s| s == sid);
    drop(subs);
    sole.then_some(att)
}

/// The key another file asks this file's callable `sid` by. `None` for a
/// sub only its own scope can name, and for one with no name: `main` of
/// another file has unnamed subs too, and they are not this one.
fn callable_key(ctx: &BagContext, sid: SymbolId) -> Option<WitnessAttachment> {
    let sym = ctx.symbols.get(sid.0 as usize)?;
    let unnamed = sym.flags.contains(crate::model::file_analysis::SymbolFlags::ANONYMOUS);
    if unnamed || matches!(sym.detail, crate::model::file_analysis::SymbolDetail::Sub { lexical: true, .. }) {
        return None;
    }
    super::ConclusionKey::returns_of(sym.package.clone()?, sym.name.clone()).to_attachment()
}

/// Under a chase of one key (`IndexReads::residual_of`), the question `q` is
/// when it is another key's: the key's own system answers it. The key itself,
/// met again beneath its own frame, is one too: its recurrence.
fn another_key(bag: &WitnessBag, q: &ReducerQuery, state: &QueryState) -> Option<super::solver::engine::Question> {
    let ctx = q.context?;
    let of = ctx.index.one_key()?;
    // How a callable ends is read off this file's bodies, never held: what it
    // waits on elsewhere is asked of the index.
    if q.attachment.asks_effects() {
        return None;
    }
    let held = |att: WitnessAttachment, question| {
        if let Some(reads) = ctx.index.left_open() {
            let mut keys = reads.keys.borrow_mut();
            if !keys.contains(&att) {
                keys.push(att);
            }
        }
        question
    };
    let own = |att: &WitnessAttachment| att == of && !state.visited.keys().any(|k| k.1 == *q.attachment);
    match q.attachment {
        WitnessAttachment::Symbol(sid) => {
            let sym = ctx.symbols.get(sid.0 as usize)?;
            if matches!(sym.detail, crate::model::file_analysis::SymbolDetail::Sub { lexical: true, .. }) {
                return None;
            }
            if ctx.index.left_open().is_none() && callable_key(ctx, *sid).and_then(|att| named_by(bag, *sid, att)).is_none() {
                return None;
            }
            let apart = ctx.index.left_open().and_then(|reads| reads.told_apart(ctx.symbols, sym));
            let (att, question) = match &sym.package {
                Some(package) if apart.is_none() => {
                    let att = super::ConclusionKey::returns_of(package.clone(), sym.name.clone()).to_attachment()?;
                    let question = question_of(&att, q);
                    (att, question)
                }
                _ => (
                    q.attachment.clone(),
                    super::solver::engine::Question::Call(super::Callee::Function {
                        name: apart.unwrap_or_else(|| sym.name.clone()), local: None, member_of: None, constructs: None, fallback: None, beside: false,
                    }),
                ),
            };
            (!own(&att)).then(|| held(att, question))
        }
        att => {
            super::ConclusionKey::from_attachment(att)?;
            (!own(att)).then(|| held(att.clone(), question_of(att, q)))
        }
    }
}

/// An arm of a loop's join that reads the join (`close_recurring`), and what
/// it came back as.
struct Recurring<'w> {
    w: &'w Witness,
    cut: u32,
    value: Option<InferredType>,
    on: StandsUnder,
}

/// What a witness still stands under once it is opened.
#[derive(Debug, Clone, Default)]
struct StandsUnder {
    /// The calls it holds under (`waits_of`).
    calls: Calls,
    /// Values still being solved, each with what it must be.
    tests: Vec<(InferredType, super::Holds)>,
}

impl StandsUnder {
    fn is_empty(&self) -> bool {
        self.calls.is_empty() && self.tests.is_empty()
    }

    /// `value`, held under these: `None` is a value nothing types.
    fn held(self, value: Option<InferredType>) -> Option<InferredType> {
        use super::solver::engine::{mint_aux, AuxOp};
        let tested = self.tests.into_iter().fold(value, |value, (of, holds)| {
            Some(mint_aux(of, AuxOp::When { holds, value: value.unwrap_or(InferredType::Unknown) }))
        });
        held_if(self.calls, Default::default(), tested)
    }
}

/// In a run of one key (`IndexReads::residual_of`), the calls of `calls` whose
/// `want` another file has a say in; empty in any other run. A fact that
/// stands or falls with one is held under it (`held_if`), so the system says
/// which value waits on which call (formalisms `Solver/Gates.lean`,
/// `held_exact`; kept apart, two swapped calls read alike, `apart_wrong`).
fn waits_of(bag: &WitnessBag, q: &ReducerQuery, calls: &[WitnessAttachment], want: EndsAsk) -> Calls {
    let Some(ctx) = q.context else { return Calls::default() };
    let Some(reads) = ctx.index.left_open() else { return Calls::default() };
    waits_of_all(bag, ctx, reads, calls, want)
}

fn waits_of_all(bag: &WitnessBag, ctx: &BagContext, reads: &super::EdgeReads, calls: &[WitnessAttachment], want: EndsAsk) -> Calls {
    let mut on: Vec<u32> = calls.iter().filter_map(|c| waits_on(bag, ctx, reads, c, want)).collect();
    on.sort_unstable();
    on.dedup();
    let parts = calls.iter().filter_map(|c| if let WitnessAttachment::ComesOut(part) = c { Some((c, *part)) } else { None });
    parts.fold(on.into_iter().collect(), |on: Calls, (at, part)| on.and(&part_waits(bag, ctx, reads, at, part)))
}

/// What a part of the ways out, at `at`, waits on.
fn part_waits(bag: &WitnessBag, ctx: &BagContext, reads: &super::EdgeReads, at: &WitnessAttachment, part: crate::model::file_analysis::WayPart) -> Calls {
    if let Some(on) = reads.parts.borrow().get(&part) {
        return on.clone();
    }
    let mut ways: Vec<Calls> = bag
        .iter_attachment(at)
        .filter_map(|w| match &w.payload {
            WitnessPayload::Gated { gates, .. } => Some(crate::util::stack::with_stack_headroom(|| waits_of_all(bag, ctx, reads, gates, EndsAsk::Ends))),
            _ => None,
        })
        .collect();
    // Any one of several ways may be the one that comes out, which no term
    // says.
    let on = match ways.len() {
        0 | 1 => ways.pop().unwrap_or_default(),
        _ => {
            if ways.iter().any(|w| !w.is_empty()) {
                reads.unsaid.set(true);
            }
            Calls::default()
        }
    };
    reads.parts.borrow_mut().insert(part, on.clone());
    on
}

/// Whether `callee` goes by a name only the engine gives
/// (`Callee::asking`), and no file has a callable of it. A file answered
/// apart from the others can't say.
fn nobodys(ctx: &BagContext, callee: &Callee) -> bool {
    let names = match callee {
        Callee::Method { name, beside: true, .. } => [Some(name.as_str()), None],
        Callee::Function { name, local: None, fallback, beside: true, .. } => [Some(name.as_str()), fallback.as_deref()],
        _ => return false,
    };
    let Some(index) = ctx.index.lookup().filter(|_| !ctx.index.holds_exits()) else { return false };
    let mut names = names.into_iter().flatten();
    names.all(|name| ctx.symbols.named(name).next().is_none() && index.def_candidates(name, Acquire::Held).is_empty())
}

/// `call` as something to wait on, or `None` where no other file changes how
/// it ends: its callee is never pinned by the call, or is this file's and
/// waits on nothing itself.
fn waits_on(bag: &WitnessBag, ctx: &BagContext, reads: &super::EdgeReads, call: &WitnessAttachment, want: EndsAsk) -> Option<u32> {
    let mut work = vec![call.clone()];
    let mut seen: Vec<WitnessAttachment> = Vec::new();
    let (mut callees, mut receivers) = (Vec::new(), Vec::new());
    while let Some(c) = work.pop() {
        if seen.contains(&c) {
            continue;
        }
        for w in bag.iter_attachment(&c) {
            let (callee, receiver) = match &w.payload {
                WitnessPayload::Edge(t @ WitnessAttachment::Expression(_)) => {
                    work.push(t.clone());
                    continue;
                }
                WitnessPayload::Invoke { callee, receiver, .. } => (callee, receiver),
                _ => continue,
            };
            match callee {
                Callee::Value(_) | Callee::Held { .. } | Callee::Construct { .. } | Callee::Runs(_) | Callee::Code(_) | Callee::Overload { .. } => return None,
                Callee::Function { local: Some(sid), member_of: None, .. } => {
                    let own = WitnessAttachment::SymbolEffects(*sid);
                    if bag.iter_attachment(&own).any(|w| matches!(w.payload, WitnessPayload::Gated { .. })) && want == EndsAsk::Ends {
                        callees.push(sub_name(ctx, *sid));
                    }
                }
                Callee::Function { name, local: Some(sid), member_of, .. } => callees.push(format!("{name} {member_of:?} {}", sub_name(ctx, *sid))),
                Callee::Method { lookup: Lookup::Receiver, .. } => {
                    let r = receiver.clone()?;
                    let at = if r.is_temporal() { w.span.start } else { Point::default() };
                    receivers.push((r, at));
                    callees.push(format!("{callee:?}"));
                }
                Callee::Method { .. } | Callee::Package { .. } | Callee::Bare { .. } | Callee::Function { .. } => callees.push(format!("{callee:?}")),
            }
        }
        seen.push(c);
    }
    if callees.is_empty() {
        return None;
    }
    if receivers.len() > 1 {
        reads.unsaid.set(true);
    }
    Some(reads.wait(super::Wait { what: format!("{want:?} {}", callees.join(", ")), receiver: receivers.pop() }))
}

/// A sub of the file by what an edit elsewhere in it leaves alone: its
/// package, its name, and its place among those of both.
fn sub_name(ctx: &BagContext, sid: SymbolId) -> String {
    let Some(sym) = ctx.symbols.get(sid.0 as usize) else { return String::new() };
    let nth = ctx.symbols.named_in(&sym.name, sym.package.as_deref()).take_while(|s| s.id != sid).filter(|s| s.kind == sym.kind).count();
    format!("{} {} {nth}", sym.package.as_deref().unwrap_or(""), sym.name)
}

/// `value` held under the calls `on`, and `back` where one of them comes
/// back; `value` as it is where there are none.
fn held_if(on: Calls, back: super::reducers::PassedArgs, value: Option<InferredType>) -> Option<InferredType> {
    if on.is_empty() {
        return value;
    }
    Some(held_under(super::solver::engine::Question::HoldsIf(on), back, value))
}

/// `value` where the calls `under` names are as it says, else `back`.
fn held_under(under: super::solver::engine::Question, back: super::reducers::PassedArgs, value: Option<InferredType>) -> InferredType {
    let no_call = super::reducers::Handed::NONE;
    mint_ask(under, None, back, ArgCount::NoCall, no_call, Some(super::solver::engine::outside()), value)
}

/// Hold what `out` gained since `stood`, from the `i`-th witness, `under`
/// what that witness stands under: nothing where that is nothing.
fn hold_since(q: &ReducerQuery, out: &mut [Witness], stood: &mut usize, under: Option<&StandsUnder>, i: usize) {
    let from = std::mem::replace(stood, out.len());
    let Some(under) = under.filter(|under| !under.is_empty()) else { return };
    let open = q.context.and_then(|ctx| Some((ctx, ctx.index.left_open()?)));
    let hold = |w: &mut Witness, value: Option<InferredType>| {
        w.payload = WitnessPayload::InferredType(BagType::of(under.clone().held(value).expect("a held value")));
    };
    for w in &mut out[from..] {
        match &w.payload {
            WitnessPayload::InferredType(t) => {
                let t = t.handed_on().clone();
                hold(w, Some(t));
            }
            // An arm nothing types: held with no value.
            WitnessPayload::Fact { family, .. } if family == super::tags::FACT_UNTYPED_ARM => hold(w, None),
            WitnessPayload::Fact { family, .. } if family == super::tags::FACT_UNDEF_ARM && !under.tests.is_empty() => hold(w, Some(InferredType::Undef)),
            _ if under.calls.is_empty() => {}
            // What is gated by it is held under what it waits on (`part_waits`).
            WitnessPayload::Effect(_) if matches!(q.attachment, WitnessAttachment::ComesOut(_)) => {}
            WitnessPayload::Effect(e) => {
                let Some((ctx, reads)) = open else { continue };
                let of = match q.attachment {
                    WitnessAttachment::SymbolEffects(sid) => sub_name(ctx, *sid),
                    other => format!("{other:?}"),
                };
                reads.ends.borrow_mut().extend(Vec::from(under.calls.clone()).into_iter().map(|n| (format!("{of} {i} {e:?}"), n)));
            }
            _ => {
                let Some((_, reads)) = open else { continue };
                crate::util::ghost_stats::count("edge.wait_unsaid");
                reads.unsaid.set(true);
            }
        }
    }
}

/// What a value declared `under` is where a comment `says` more of it. Which
/// of the two is sharper turns on what the reader of a row fills in, where
/// one is left to it.
fn refined_by_reader(q: &ReducerQuery, says: InferredType, under: InferredType) -> InferredType {
    let left = |t: &InferredType| t.receiver_arms().iter().any(super::solver::engine::is_left_to_reader);
    if q.context.is_none_or(|c| !c.index.holds_exits()) || !left(&says) && !left(&under) {
        return crate::model::file_analysis::refined(&says, &under, class_order(q));
    }
    let both = ReturnExpr::Refined { says: Box::new(ReturnExpr::Arg(0)), under: Box::new(ReturnExpr::Arg(1)) };
    let args = super::reducers::PassedArgs::new(vec![says, under]);
    let question = super::solver::engine::Question::Stated(Box::new(both));
    hold_exit(q, question, None, args, ArgCount::Exactly(2), super::reducers::Handed::NONE, None)
}

/// An exit of a chase whose index holds its exits (`IndexReads::residual`):
/// the question, held as an unknown of the answer's system, with the
/// receiver it carries as the unknown's base. A run that says what the file
/// waits on (`IndexReads::residual_of`) holds the answer by name too, so no
/// loop over it is closed as if nothing were left to ask.
fn hold_exit(
    q: &ReducerQuery,
    question: super::solver::engine::Question,
    receiver: Option<InferredType>,
    args: super::reducers::PassedArgs,
    arity: ArgCount,
    demand: super::reducers::Handed,
    otherwise: Option<InferredType>,
) -> InferredType {
    let answer = q.context.and_then(|c| c.index.left_open()).map(|_| super::solver::engine::outside());
    mint_ask(question, receiver, args, arity, demand, answer, otherwise)
}

fn mint_ask(
    question: super::solver::engine::Question,
    receiver: Option<InferredType>,
    args: super::reducers::PassedArgs,
    arity: ArgCount,
    demand: super::reducers::Handed,
    answer: Option<InferredType>,
    otherwise: Option<InferredType>,
) -> InferredType {
    let call = super::solver::engine::AskCall { question, args, arity, demand, on_receiver: receiver.is_some(), answer, otherwise };
    super::solver::engine::mint_aux(receiver.unwrap_or(InferredType::Unknown), super::solver::engine::AuxOp::Ask(Box::new(call)))
}

/// The answers the residual runs over one bag share (`edge_row`). Its entries
/// name the bag by address, so it is one bag's and goes no further.
#[derive(Default)]
pub(crate) struct EdgeMemo {
    answers: super::QueryMap<PathMemoKey, MemoEntry>,
    by_reads: ReadKeyed,
    write_folds: RunFolds,
    /// What the answers name: the questions the runs left for other files.
    pub(crate) exits: super::solver::engine::Exits,
}

/// The stored-system key of an ask, and the clean answers one residual run
/// of a file hands the next.
mod stored {
    use super::super::solver::stored::{StoredKey, StoredRow};
    use super::super::ConclusionKey;
    use super::ReducerQuery;

    pub(super) fn key_of(q: &ReducerQuery, ladder: &super::ClassLadder) -> Option<StoredKey> {
        let key = ConclusionKey::from_attachment(q.attachment)?;
        let callable = ladder.callable.is_some();
        // One row answers for every object of the class (`answer_residual`).
        let args = q.arg_shape().passed_values().on_any();
        Some(StoredKey {
            key,
            receiver: q.receiver().is_some(),
            nargs: args.len() as u32,
            passed_as: args.passed_as().to_vec(),
            arity: if callable { q.arity_hint() } else { super::ArgCount::NoCall },
            demand: if callable { q.keyed().demand } else { None },
        })
    }

    /// The row of what is written at `at`: asked by nobody's call.
    pub(super) fn written_at(at: crate::model::file_analysis::Span) -> StoredKey {
        StoredKey { key: ConclusionKey::Written(at), receiver: false, nargs: 0, passed_as: Vec::new(), arity: super::ArgCount::NoCall, demand: None }
    }

    /// The rows of a bag the index holds no copy of, for the memo scope: an
    /// edited buffer's, and `None` while one is being solved.
    #[derive(Default)]
    struct Scoped(crate::model::witnesses::QueryMap<(crate::model::witnesses::BagId, StoredKey), Option<std::sync::Arc<StoredRow>>>);

    /// The row `key` of `bag`, solved by the first who asks. `None` to one
    /// who asks while it is being solved.
    pub(super) fn scoped_row(bag: crate::model::witnesses::BagId, key: StoredKey, solve: impl FnOnce() -> StoredRow) -> Option<std::sync::Arc<StoredRow>> {
        if bag == crate::model::witnesses::BagId::Unnamed {
            return None;
        }
        let at = (bag, key);
        if let Some(met) = super::with_scope_held(|s: &mut Scoped| s.0.get(&at).cloned()) {
            return met;
        }
        super::with_scope_held(|s: &mut Scoped| s.0.insert(at.clone(), None));
        let row = std::sync::Arc::new(solve());
        super::with_scope_held(|s: &mut Scoped| s.0.insert(at, Some(row.clone())));
        Some(row)
    }

    type Answers = crate::model::witnesses::QueryMap<super::PathMemoKey, super::MemoEntry>;
    type ByBag = crate::model::witnesses::QueryMap<crate::model::witnesses::BagId, (Answers, usize)>;

    /// Bytes each half of `Kept` may hold, an estimate (`path_memo_entry_bytes`).
    /// Solving Math::BigFloat's rows with nothing kept takes twice the time.
    const KEPT_BYTES: usize = 64 << 20;

    /// The clean answers the residual runs of one memo scope hand each other,
    /// by the bag they are over, whose name covers all they read of the file.
    /// Full, it ages as the fold memo does; an edited file's earlier answers
    /// go with the scope.
    #[derive(Default)]
    pub(super) struct Kept {
        young: ByBag,
        /// What `young` held when it last filled.
        older: ByBag,
        young_bytes: usize,
    }

    impl Kept {
        /// Taken, not copied: a nested run over the same bag starts empty.
        pub(super) fn take(&mut self, bag: crate::model::witnesses::BagId) -> Answers {
            if let Some((answers, bytes)) = self.young.remove(&bag) {
                self.young_bytes -= bytes;
                return answers;
            }
            self.older.remove(&bag).map(|(answers, _)| answers).unwrap_or_default()
        }

        /// Back after the run; what a nested run kept meanwhile is merged in.
        pub(super) fn put(&mut self, bag: crate::model::witnesses::BagId, answers: Answers) {
            self.put_within(bag, answers, KEPT_BYTES);
        }

        fn put_within(&mut self, bag: crate::model::witnesses::BagId, mut answers: Answers, cap: usize) {
            for (key, entry) in self.take(bag) {
                answers.entry(key).or_insert(entry);
            }
            let bytes = answers.iter().map(|(k, e)| super::path_memo_entry_bytes(k, e)).sum();
            if bytes > cap {
                crate::util::ghost_stats::count("stored.kept_too_big");
                return;
            }
            if self.young_bytes + bytes > cap {
                crate::util::ghost_stats::count("stored.kept_aged");
                self.older = std::mem::take(&mut self.young);
                self.young_bytes = 0;
            }
            self.young_bytes += bytes;
            self.young.insert(bag, (answers, bytes));
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::model::witnesses::{BagId, WitnessAttachment};

        fn one_answer(name: &str) -> Answers {
            let att = WitnessAttachment::TypeName(name.into());
            let q = super::super::ReducerQuery::new(&att, None);
            let key = (super::super::visited_key(&Default::default(), &q), None);
            [(key, (std::sync::Arc::new(super::super::ReducedValue::None), Default::default(), super::super::Taint::CLEAN, None))].into_iter().collect()
        }

        /// A sweep reads rows off thousands of files: the oldest go, and a
        /// file read again since stays.
        #[test]
        fn what_is_kept_stays_under_its_cap() {
            let bags: Vec<BagId> = (0..50).map(|_| BagId::written()).collect();
            let each: usize = one_answer("f").iter().map(|(k, e)| super::super::path_memo_entry_bytes(k, e)).sum();
            let cap = 4 * each;
            let mut kept = Kept::default();
            for &bag in &bags {
                kept.put_within(bag, one_answer("f"), cap);
                let hot = kept.take(bags[0]);
                assert_eq!(hot.len(), 1, "read at every step, so never the oldest");
                kept.put_within(bags[0], hot, cap);
                assert!(kept.young_bytes <= cap);
                assert!(kept.young.len() + kept.older.len() <= 8);
            }
            assert!(kept.take(bags[1]).is_empty());
        }

        /// What a nested run over the same bag kept is not lost to its asker's.
        #[test]
        fn a_nested_runs_answers_are_merged() {
            let bag = BagId::written();
            let mut kept = Kept::default();
            kept.put(bag, one_answer("inner"));
            kept.put(bag, one_answer("outer"));
            assert_eq!(kept.take(bag).len(), 2);
        }
    }
}
