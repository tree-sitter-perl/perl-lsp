//! The resolution session: a memo for cross-file consult ANSWERS that
//! survives across top-level registry queries.
//!
//! `QueryState`'s memo dedups within ONE `ReducerRegistry::query`. A
//! backward reference walk issues one such query per candidate call site,
//! and each re-derives the same `Member{package, method}` lattice
//! from scratch — at 138k files (5–12 files declaring a common package
//! name, mutual imports throughout) that re-derivation is combinatorial
//! and the verb never returns. The session is the outer memo: opened for
//! the duration of one walk, keyed on the CANDIDATE FILE's path rather
//! than a bag address, so it needs no pins and cannot ABA.
//!
//! Validity rides `CrossFileLookup::resolution_epoch()` — the same
//! additive counter the enrichment-key memo validates against. Any index
//! mutation moves it and the session drops everything; over-invalidation
//! is the safe direction.
//!
//! Soundness gates, all load-bearing:
//! - **One lookup, one set of answers.** Entries are used only for queries
//!   running under the lookup they were made under (`Answers`): a pack
//!   file's `ScopedLookup` is a different one from the index it wraps, so
//!   its closure-narrowed candidate view never reads an answer made under
//!   the unscoped index (nor makes one).
//! - **No torn answers.** What was computed across an index mutation is
//!   not kept (`AsOf`).
//! - **Complete values only.** A value computed while the cycle guard cut
//!   a key that lies ABOVE the candidate's own subtree depends on the path
//!   that produced it; reusing it elsewhere would serve a truncated
//!   answer. `QueryState` tracks the shallowest blocked depth, and the
//!   memo declines to store when it is above the evaluation's own root.
//! - **Full query identity in the key.** Attachment, receiver identity,
//!   arity hint and point all ride the key for the same reason
//!   they ride `QueryState`'s: two queries differing in any of them can
//!   resolve differently.

use crate::model::file_analysis::Acquire;
use super::*;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::model::file_analysis::{CrossFileLookup, Declarers, ReceiverClasses, ReceiverSource};

/// Which view of a candidate file the answer came from is NOT part of the
/// key: `candidate_answer` memoizes the candidate's WHOLE contribution
/// (raw bag, then the enriched-overlay retry), which is what the caller
/// consumes as one unit.
#[derive(PartialEq, Eq, Hash, Clone)]
struct CandidateKey {
    /// Interned candidate path — a `u32` so the millions of lookups hash
    /// four bytes instead of a `PathBuf`.
    path: u32,
    attachment: WitnessAttachment,
    receiver: Option<String>,
    arity: ArgCount,
    /// A callable's arms can turn on the caller's demand, so two demands
    /// are two answers.
    demand: Option<super::CallDemand>,
    /// `CallArgs::types_key`.
    args: Option<super::reducers::ArgTypes>,
    point: Option<ReadPoint>,
}

/// The SESSION-independent spelling of a candidate consult: what one
/// (point-free) query asks of one candidate file, minus the path (the
/// sweep-tier store pairs it with the path itself). The public sibling of
/// `CandidateKey`, carried across `CrossFileLookup::sweep_consult_answer`
/// so a batch sweep can remember verdicts ACROSS files and workers — the
/// session memo is thread-local and per-verb, and first-encounter pairs
/// per build are exactly the n² a package-main corpus produces.
#[derive(PartialEq, Eq, Hash, Clone)]
pub struct ConsultVerdictKey {
    pub attachment: WitnessAttachment,
    pub receiver: Option<String>,
    pub arity: ArgCount,
    pub demand: Option<super::CallDemand>,
    /// `CallArgs::types_key`.
    pub args: Option<super::reducers::ArgTypes>,
}

impl ConsultVerdictKey {
    /// The key for `q`, point-normalized by construction (the sweep tier
    /// only ever stores point-free verdicts — cross-file sub-queries
    /// normalize the consumer's point out).
    pub fn of(q: &ReducerQuery) -> ConsultVerdictKey {
        ConsultVerdictKey {
            attachment: q.attachment.clone(),
            receiver: q.keyed().receiver.as_ref().map(|t| format!("{t:?}")),
            arity: q.keyed().arity_hint,
            demand: q.keyed().demand,
            args: q.keyed().args_types_key(),
        }
    }
}

struct SessionState {
    walk: Walk,
    /// What the lookup the session was opened on answered.
    opened: Answers,
    /// What the scope last asked under answered. A walk over pack files
    /// asks through a scope of the index it opened on, never through that
    /// index itself. One slot, because a walk asks under one scope at a
    /// time: a file scoped by its own closure is done with when the next
    /// one starts.
    scope: Option<Answers>,
}

/// The walk's own state, whatever lookup it asks under.
struct Walk {
    id: SessionId,
    /// Consult budget for the whole walk. Even memoized, some query at
    /// some scale exceeds any bound; a capped, marked-incomplete answer
    /// beats one that never returns.
    ///
    /// TWO units, because neither alone is sizable. A COUNT is
    /// deterministic — the same query degrades at the same place on every
    /// run — but cannot be sized: a consult costs microseconds on a warm
    /// small project and ~2.5 ms at 138k files (~9 blob rehydrations
    /// each), so any count generous enough for a healthy workspace walk
    /// (Koha: ~5k) is already tens of seconds at scale. A DEADLINE is
    /// scale-free and gives the verb a real latency contract, at the cost
    /// of being load-dependent. The count is set far above anything a
    /// real query reaches, so it is the deterministic backstop and the
    /// clock is what actually fires.
    fuel: u64,
    deadline: Option<std::time::Instant>,
    /// Set when `fuel` ran out — the walk's answer is an
    /// under-approximation from that point on.
    exhausted: bool,
    stats: SessionStats,
}

/// The answers of one lookup: valid under it alone (see the
/// visibility-scope gate above).
struct Answers {
    index_id: usize,
    /// `resolution_epoch()` when these were last known good.
    epoch: u64,
    paths: HashMap<PathBuf, u32>,
    memo: HashMap<CandidateKey, CandidateAnswer>,
    /// `visible_declarers` is a clone + sort of the whole candidate
    /// vec per call; one walk asks for the same class millions of times.
    candidates: HashMap<String, Arc<Declarers>>,
    /// Receiver answers by (analysis copy, ref index), switched on by
    /// `enter_with_receivers`: a publish stamps a file and then lints it,
    /// and both read the receiver of every member access. `None` keeps a
    /// long walk (references, a sweep) from collecting one entry per member
    /// access of every file it enriches.
    receivers: Option<HashMap<(u64, usize), (ReceiverClasses, ReceiverSource)>>,
}

/// The index state a computation began under. An answer read across a
/// mutation is no epoch's: part of it saw the index before, part after. So
/// everything kept in the session says when it began, and is kept only if
/// nothing moved since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AsOf(u64);

impl AsOf {
    pub(crate) fn now(idx: &dyn CrossFileLookup) -> AsOf {
        AsOf(idx.resolution_epoch())
    }
}

/// `with_session`, for keeping an answer whose computation began at `began`.
fn keep(idx: &dyn CrossFileLookup, began: AsOf, f: impl FnOnce(&mut Answers)) {
    with_session(idx, |_, st| match st.epoch == began.0 {
        true => f(st),
        false => crate::util::ghost_stats::count("session.kept_nothing_torn"),
    });
}

impl Answers {
    fn of(idx: &dyn CrossFileLookup) -> Answers {
        Answers {
            index_id: idx.identity(),
            epoch: idx.resolution_epoch(),
            paths: HashMap::new(),
            memo: HashMap::new(),
            candidates: HashMap::new(),
            receivers: None,
        }
    }
}

/// What the session did — the memo's whole point, in two numbers.
/// Always accounted (the session only exists inside a walk, so this is two
/// increments per consult, not a gated instrument).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SessionStats {
    /// Candidate evaluations actually performed.
    pub consults: u64,
    /// Candidate evaluations answered from the memo.
    pub hits: u64,
    /// Consults refused once the budget was gone.
    pub refusals: u64,
}

thread_local! {
    static NEXT_SESSION: std::cell::Cell<SessionId> = const { std::cell::Cell::new(SessionId::MIN) };
    static SESSION: RefCell<Option<SessionState>> = const { RefCell::new(None) };
    /// Degradation verdict of the walk that just CLOSED on this thread.
    /// `references` returns `Location[]` — the protocol has no
    /// `isIncomplete` for it (that lives on `CompletionList`) — so the
    /// verdict has to leave the walk out of band. It is published here on
    /// the owning guard's drop and read by the handler immediately after,
    /// on the same thread, before it can be overwritten.
    static LAST_WALK_DEGRADED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Consult budget for one walk. Sized from measurement: a workspace-scale
/// `references` needs low tens of thousands of cross-file consults, so
/// this is ~two orders of margin over a healthy query and still bounds
/// the pathological one. `PERL_LSP_RESOLVE_FUEL=0` disables the budget.
fn default_fuel() -> u64 {
    crate::util::settings::Budget::ResolveFuel
        .number()
        .map(|v| if v == 0 { u64::MAX } else { v })
        .unwrap_or(5_000_000)
}

/// Wall-clock half of the budget. `0` = unbounded.
fn default_budget_ms() -> u64 {
    crate::util::settings::Budget::ResolveMilliseconds.number().unwrap_or(30_000)
}

fn default_deadline() -> Option<std::time::Instant> {
    match default_budget_ms() {
        0 => None,
        ms => Some(std::time::Instant::now() + std::time::Duration::from_millis(ms)),
    }
}

/// RAII handle. Only the OUTERMOST guard owns the session — a nested
/// `enter` (a verb that composes two walks) rides the open one rather
/// than resetting the memo mid-walk.
pub struct ResolutionSession {
    owns: bool,
}

impl ResolutionSession {
    /// Open a session for `idx`. `None` (no cross-file index) opens
    /// nothing: every memoizable consult goes through a lookup.
    pub fn enter(idx: Option<&dyn CrossFileLookup>) -> ResolutionSession {
        Self::enter_with_budget(idx, default_fuel())
    }

    /// `enter` with an explicit consult budget — the seam a caller with its
    /// own latency contract (or a test) sets the bound from.
    pub fn enter_with_budget(
        idx: Option<&dyn CrossFileLookup>,
        fuel: u64,
    ) -> ResolutionSession {
        let Some(idx) = idx else {
            return ResolutionSession { owns: false };
        };
        SESSION.with(|s| {
            let mut slot = s.borrow_mut();
            if slot.is_some() {
                return ResolutionSession { owns: false };
            }
            *slot = Some(SessionState {
                walk: Walk {
                    id: NEXT_SESSION.with(|n| n.replace(n.get().saturating_add(1))),
                    fuel,
                    deadline: default_deadline(),
                    exhausted: false,
                    stats: SessionStats::default(),
                },
                opened: Answers::of(idx),
                scope: None,
            });
            ResolutionSession { owns: true }
        })
    }

    /// Run `wait` without spending the open session's time: the budget
    /// bounds what the walk works out, not how long a dependency takes to
    /// land.
    pub fn off_the_clock<R>(wait: impl FnOnce() -> R) -> R {
        let from = std::time::Instant::now();
        let out = wait();
        SESSION.with(|s| {
            if let Some(deadline) = s.borrow_mut().as_mut().and_then(|st| st.walk.deadline.as_mut()) {
                *deadline += from.elapsed();
            }
        });
        out
    }

    /// `enter`, with the receiver memo switched on for the session — the
    /// open one when this nests. For a walk that stamps a file and then
    /// reads its receivers again (enrich, then lint).
    pub fn enter_with_receivers(idx: &dyn CrossFileLookup) -> ResolutionSession {
        let session = Self::enter(Some(idx));
        with_session(idx, |_, st| {
            st.receivers.get_or_insert_with(HashMap::new);
        });
        session
    }

    /// The remembered receiver of ref `ref_idx` in analysis copy
    /// `instance`, resolved under `idx`: the session's memo, else the open
    /// sweep's.
    pub fn receiver_answer(
        idx: &dyn CrossFileLookup,
        instance: u64,
        ref_idx: usize,
    ) -> Option<(ReceiverClasses, ReceiverSource)> {
        with_session(idx, |_, st| st.receivers.as_ref()?.get(&(instance, ref_idx)).cloned())
            .flatten()
            .or_else(|| SweepReceivers::answer(idx, instance, ref_idx))
    }

    /// Remember a receiver answer, in each memo that is on.
    pub fn remember_receiver(
        idx: &dyn CrossFileLookup,
        instance: u64,
        ref_idx: usize,
        began: AsOf,
        answer: &(ReceiverClasses, ReceiverSource),
    ) {
        keep(idx, began, |st| {
            if let Some(receivers) = st.receivers.as_mut() {
                receivers.insert((instance, ref_idx), answer.clone());
            }
        });
        if AsOf::now(idx) == began {
            SweepReceivers::remember(idx, instance, ref_idx, answer);
        }
    }

    /// Did this walk run out of consult budget? Test-only: the budget pins
    /// read it before the guard drops (production reads the taken twin below).
    #[cfg(test)]
    pub fn degraded() -> bool {
        SESSION.with(|s| s.borrow().as_ref().is_some_and(|st| st.walk.exhausted))
    }

    /// Did the walk that just closed on this thread under-answer? Read it
    /// IMMEDIATELY after the projection returns, on the projection's own
    /// thread; the read clears it, so a later walk cannot inherit a stale
    /// verdict. A caller with a user-visible channel (the LSP handler's
    /// `window/showMessage`) owes them the warning — a degradation that
    /// only reaches a server log is a silently short answer.
    pub fn take_last_walk_degraded() -> bool {
        LAST_WALK_DEGRADED.with(|c| c.replace(false))
    }

    /// Consults performed vs answered from the memo for the open session.
    /// `None` when no session is open. Test-only: the memo pins read it.
    #[cfg(test)]
    pub fn stats() -> Option<SessionStats> {
        SESSION.with(|s| s.borrow().as_ref().map(|st| st.walk.stats))
    }


    /// Run `f` in a session of its own, the thread's open one set aside and
    /// put back after. A session keeps answers a cycle cut short
    /// (`remember_candidate_answer`), so what it answers turns on what was
    /// asked in it before; `f` hears of nothing asked outside it.
    pub fn apart<R>(idx: &dyn CrossFileLookup, f: impl FnOnce() -> R) -> R {
        struct Before(Option<SessionState>);
        impl Drop for Before {
            fn drop(&mut self) {
                SESSION.with(|s| *s.borrow_mut() = self.0.take());
            }
        }
        let _before = Before(SESSION.with(|s| s.borrow_mut().take()));
        let _own = Self::enter(Some(idx));
        f()
    }

    /// Declare that this walk answered with less than it could have. Any
    /// degradation a consumer cannot otherwise see routes here — the
    /// budget, and the enrichment depth cap, whose declines silently serve
    /// a raw bag where an enriched one was due. A degradation nobody can
    /// observe is the failure mode this codebase keeps finding: not a
    /// crash, a quietly smaller answer.
    pub fn mark_degraded(reason: &str) {
        SESSION.with(|s| {
            if let Some(st) = s.borrow_mut().as_mut().map(|st| &mut st.walk) {
                if !st.exhausted {
                    st.exhausted = true;
                    eprintln!(
                        "perl-lsp: resolution degraded ({reason}) — this answer is an \
                         UNDER-APPROXIMATION, not a complete one."
                    );
                }
            }
        });
    }
}

/// The open walk's budget, for a walk whose files are read on several threads.
/// Each part has a session of its own (`ResolutionSession::apart`), because
/// which part a thread takes after another is chance.
pub struct SharedWalk {
    /// What each part may consult: what the walk had left when it split, not
    /// a share, which would turn on how many parts there are.
    fuel: u64,
    deadline: Option<std::time::Instant>,
    /// Time the parts spent waiting (`off_the_clock`), given back to those
    /// still to come.
    waited: std::sync::atomic::AtomicU64,
    degraded: std::sync::atomic::AtomicBool,
}

impl SharedWalk {
    /// The budget of the session open on this thread, or a fresh one.
    pub fn of_the_open_session() -> SharedWalk {
        let open = SESSION.with(|s| s.borrow().as_ref().map(|st| (st.walk.fuel, st.walk.deadline)));
        let (fuel, deadline) = open.unwrap_or_else(|| (default_fuel(), default_deadline()));
        SharedWalk { fuel, deadline, waited: Default::default(), degraded: Default::default() }
    }

    /// Run `read` in a session of its own on this budget.
    pub fn part<R>(&self, idx: &dyn CrossFileLookup, read: impl FnOnce() -> R) -> R {
        use std::sync::atomic::Ordering::Relaxed;
        let deadline = self.deadline.map(|at| at + std::time::Duration::from_nanos(self.waited.load(Relaxed)));
        ResolutionSession::apart(idx, || {
            SESSION.with(|s| {
                if let Some(st) = s.borrow_mut().as_mut() {
                    st.walk.fuel = self.fuel;
                    st.walk.deadline = deadline;
                }
            });
            let out = read();
            SESSION.with(|s| {
                let Some((ends, exhausted)) = s.borrow().as_ref().map(|st| (st.walk.deadline, st.walk.exhausted)) else { return };
                if let (Some(from), Some(to)) = (deadline, ends) {
                    self.waited.fetch_add(to.saturating_duration_since(from).as_nanos() as u64, Relaxed);
                }
                if exhausted {
                    self.degraded.store(true, Relaxed);
                }
            });
            out
        })
    }

    /// Say on the asking thread's session what the parts' sessions met.
    pub fn close(self) {
        if self.degraded.into_inner() {
            SESSION.with(|s| {
                if let Some(st) = s.borrow_mut().as_mut() {
                    st.walk.exhausted = true;
                }
            });
        }
    }
}

impl Drop for ResolutionSession {
    fn drop(&mut self) {
        if self.owns {
            let degraded = SESSION.with(|s| {
                let st = s.borrow_mut().take();
                st.is_some_and(|st| st.walk.exhausted)
            });
            LAST_WALK_DEGRADED.with(|c| c.set(degraded));
        }
    }
}

/// Run `f` on the open walk and what it remembers under `idx`. A moved
/// epoch clears those answers first (the index changed under us; every
/// remembered answer is suspect).
fn with_session<R>(
    idx: &dyn CrossFileLookup,
    f: impl FnOnce(&mut Walk, &mut Answers) -> R,
) -> Option<R> {
    let id = idx.identity();
    SESSION.with(|s| {
        let mut slot = s.borrow_mut();
        let Some(st) = slot.as_mut() else {
            // No walk open on this thread — the consult belongs to a
            // background cascade (enrichment, the open-doc heal), not to a
            // verb. Counted because "the memo did not apply" is the first
            // thing to check when a walk stays slow.
            crate::util::ghost_stats::count("session.absent");
            return None;
        };
        let answers = match st.opened.index_id == id {
            true => &mut st.opened,
            false => {
                st.scope.take_if(|a| a.index_id != id);
                st.scope.get_or_insert_with(|| Answers::of(idx))
            }
        };
        if answers.epoch != idx.resolution_epoch() {
            crate::util::ghost_stats::count("session.epoch_clear");
            let receivers = answers.receivers.take().map(|_| HashMap::new());
            *answers = Answers { receivers, ..Answers::of(idx) };
        }
        Some(f(&mut st.walk, answers))
    })
}

impl Answers {
    fn intern(&mut self, path: &Path) -> u32 {
        if let Some(id) = self.paths.get(path) {
            return *id;
        }
        let id = self.paths.len() as u32;
        self.paths.insert(path.to_path_buf(), id);
        id
    }
}

/// `visible_declarers` behind the session. The index spelling clones
/// and re-sorts the candidate vec per call; one walk asks the same
/// question millions of times, so the sorted vec is shared by `Arc`.
/// A type read needs the class's content, so a miss lands it
/// (`Acquire::Land`); the memo holds only such answers.
pub(super) fn visible_declarers(
    idx: &dyn CrossFileLookup,
    class: &str,
) -> Arc<Declarers> {
    if let Some(hit) = with_session(idx, |_, st| {
        st.candidates.get(class).map(Arc::clone).inspect(|_| {
            crate::util::ghost_stats::count("session.candidates_hit");
        })
    })
    .flatten()
    {
        return hit;
    }
    let began = AsOf::now(idx);
    let v = Arc::new(idx.visible_declarers(class, Acquire::Land));
    keep(idx, began, |st| {
        st.candidates.insert(class.to_string(), Arc::clone(&v));
    });
    v
}

/// A candidate's remembered contribution: its value, the binders of the
/// question it read, and what its walk recorded beside them (exits, poison,
/// a dispatch through the invocant). A hit replays the effect as a
/// fold-memo hit does, so a chase served from here records what walking
/// the candidate again would: an answer stored with the walk's effect and
/// one served without it are two effects for one question, and the read
/// audit then sees a binder difference that is only this memo's.
/// `None`: no walk made it (a baked answer, a pre-filter skip, a sweep
/// verdict).
#[derive(Clone)]
pub(super) struct CandidateAnswer {
    pub value: Arc<ReducedValue>,
    pub read: Binders,
    pub effect: Option<Arc<ChaseTrace>>,
    /// What making it cost, charged again by a hit (`registry::Paid`).
    pub paid: super::registry::Paid,
}

/// The remembered answer for "what does candidate file `path` contribute
/// to this query", or `None` when the session can't answer.
pub(super) fn candidate_answer(
    idx: &dyn CrossFileLookup,
    path: &Path,
    q: &ReducerQuery,
) -> Option<CandidateAnswer> {
    with_session(idx, |walk, st| {
        let id = *st.paths.get(path)?;
        let key = candidate_key(id, q);
        let hit = st.memo.get(&key).cloned();
        if hit.is_some() {
            walk.stats.hits += 1;
            crate::util::ghost_stats::count("session.memo_hit");
        }
        hit
    })
    .flatten()
}

/// Remember a candidate's contribution, and the binders of the question
/// it read to make it: a hit reads those on the asker's behalf.
///
/// A value the cycle guard truncated is remembered like any other. That is
/// the SAME acceptance `QueryState`'s own memo already makes — it stores
/// every off-path resolution regardless of whether an ancestor cut fed it,
/// and reuses it elsewhere in the query where that ancestor is not on the
/// path. The session widens the window from one query to one walk; it does
/// not introduce a new class of answer. Refusing truncated values was
/// measured instead: mutual imports make cuts near-universal at CPAN scale
/// (508,319 refusals against 5,870 stores in one walk), so the strict memo
/// remembered nothing and the walk still did not return.
pub(super) fn remember_candidate_answer(
    idx: &dyn CrossFileLookup,
    began: AsOf,
    path: &Path,
    q: &ReducerQuery,
    value: &ReducedValue,
    read: Binders,
    effect: Option<Arc<ChaseTrace>>,
    paid: super::registry::Paid,
) {
    // A spent budget may have stopped some frame of it: its query's path.
    if crate::util::query_budget::spent().is_some() {
        return;
    }
    keep(idx, began, |st| {
        let id = st.intern(path);
        let key = candidate_key(id, q);
        st.memo.insert(key, CandidateAnswer { value: Arc::new(value.clone()), read, effect, paid });
        crate::util::ghost_stats::count("session.memo_store");
    });
}

/// `remember_candidate_answer` for an answer made earlier in the query,
/// under the point-free key its sweep verdict has.
pub(super) fn remember_candidate_verdict(
    idx: &dyn CrossFileLookup,
    began: AsOf,
    path: &Path,
    key: &ConsultVerdictKey,
    value: &Arc<ReducedValue>,
    read: Binders,
    effect: Option<Arc<ChaseTrace>>,
    paid: super::registry::Paid,
) {
    if crate::util::query_budget::spent().is_some() {
        return;
    }
    keep(idx, began, |st| {
        let key = CandidateKey {
            path: st.intern(path),
            attachment: key.attachment.clone(),
            receiver: key.receiver.clone(),
            arity: key.arity,
            demand: key.demand,
            args: key.args.clone(),
            point: None,
        };
        st.memo.insert(key, CandidateAnswer { value: Arc::clone(value), read, effect, paid });
        crate::util::ghost_stats::count("session.memo_store");
    });
}

fn candidate_key(path: u32, q: &ReducerQuery) -> CandidateKey {
    CandidateKey {
        path,
        attachment: q.attachment.clone(),
        receiver: q.keyed().receiver.as_ref().map(|t| format!("{t:?}")),
        arity: q.keyed().arity_hint,
        demand: q.keyed().demand,
        args: q.keyed().args_types_key(),
        point: q.keyed().point,
    }
}

/// Is there budget left to chase cross-file at all? Read-only — the
/// per-candidate spend still happens in the loop. Marks the walk degraded
/// the first time it answers `false`.
pub(super) fn budget_available(idx: &dyn CrossFileLookup) -> bool {
    with_session(idx, |st, _| {
        let out_of_time = st.deadline.is_some_and(|d| std::time::Instant::now() >= d);
        if st.fuel > 0 && !out_of_time {
            return true;
        }
        note_exhausted(st, out_of_time);
        false
    })
    .unwrap_or(true)
}

/// One session on this thread, told apart from every other it has opened.
pub(super) type SessionId = std::num::NonZeroU64;

/// The open session, once its budget is gone: from then until it closes it
/// refuses every consult asked of it.
pub(super) fn refusing() -> Option<SessionId> {
    SESSION.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| &st.walk)
            .filter(|st| st.fuel == 0 || st.deadline.is_some_and(|d| std::time::Instant::now() >= d))
            .map(|st| st.id)
    })
}

fn note_exhausted(st: &mut Walk, out_of_time: bool) {
    if !st.exhausted {
        st.exhausted = true;
        eprintln!(
            "perl-lsp: resolution budget exhausted ({}) — this answer is an \
             UNDER-APPROXIMATION, not a complete one. \
             PERL_LSP_RESOLVE_BUDGET_MILLISECONDS / PERL_LSP_RESOLVE_FUEL raise it \
             (0 = unbounded).",
            if out_of_time { "time" } else { "consults" },
        );
    }
    st.stats.refusals += 1;
    crate::util::ghost_stats::count("session.budget_exhausted");
    // Per-file companion: exhaustion degrades this FILE's answers to an
    // under-approximation, silently. The aggregate says it happened; only
    // per-file attribution says to whom — FHEM warm ran 1,246 exhaustions in
    // one rep with byte-identical output, i.e. one slow box away from warm
    // diagnostics quietly diverging from cold, with no way to name the files.
    crate::util::ghost_stats::count_for_file("session.budget_exhausted", 1);
}

/// Spend one unit of the walk's consult budget. `false` once the budget
/// is gone — the caller answers from what it already has and the walk is
/// marked degraded. No session (a plain hover, a test) ⇒ no budget.
pub(super) fn spend_consult(idx: &dyn CrossFileLookup) -> bool {
    with_session(idx, |st, _| {
        let out_of_time = st.deadline.is_some_and(|d| std::time::Instant::now() >= d);
        if st.fuel == 0 || out_of_time {
            note_exhausted(st, out_of_time);
            return false;
        }
        st.fuel -= 1;
        st.stats.consults += 1;
        true
    })
    .unwrap_or(true)
}

type SweepReceiverKey = (usize, u64, u64, usize);

#[derive(Default)]
struct SweepReceiverMemo {
    answers: dashmap::DashMap<SweepReceiverKey, (ReceiverClasses, ReceiverSource)>,
    /// One whole-file pass per analysis copy and index state.
    files: dashmap::DashMap<(usize, u64, u64), std::sync::Arc<std::sync::OnceLock<()>>>,
}

static SWEEP_RECEIVERS: std::sync::RwLock<Option<SweepReceiverMemo>> = std::sync::RwLock::new(None);

thread_local! {
    static FILE_PASS_RUNNING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The receiver memo of a whole-index sweep (`--heatmap`), open while the
/// guard lives. A sweep asks for the references of every declaration, and
/// each walk reads the receivers of the member accesses whose name
/// matches, one at a time and each in a session of its own. Asked alone, a
/// late link of a chain (`$x = $x->m($y)` twenty times) re-solves every
/// link before it, so a file's receivers cost the square of its chain.
/// The first receiver a sweep reads in a file resolves every member access
/// of that file in source order inside one pass (`file_pass`), as a publish
/// does, and every later read is a lookup. Keyed by the index (identity and
/// epoch: a mutation leaves old answers unread), the analysis copy and the
/// ref. It holds one answer per member access of each file the sweep
/// reads a receiver in, for the sweep's life, beside the corpus the sweep
/// already holds whole.
pub struct SweepReceivers(());

impl SweepReceivers {
    /// Open the memo.
    pub fn open() -> Self {
        if let Ok(mut slot) = SWEEP_RECEIVERS.write() {
            *slot = Some(SweepReceiverMemo::default());
        }
        SweepReceivers(())
    }

    fn key(idx: &dyn CrossFileLookup, instance: u64, ref_idx: usize) -> SweepReceiverKey {
        (idx.identity(), idx.resolution_epoch(), instance, ref_idx)
    }

    fn answer(idx: &dyn CrossFileLookup, instance: u64, ref_idx: usize) -> Option<(ReceiverClasses, ReceiverSource)> {
        let slot = SWEEP_RECEIVERS.read().ok()?;
        let hit = slot.as_ref()?.answers.get(&Self::key(idx, instance, ref_idx)).map(|e| e.value().clone());
        if hit.is_some() {
            crate::util::ghost_stats::count("sweep.receiver_hit");
        }
        hit
    }

    fn remember(idx: &dyn CrossFileLookup, instance: u64, ref_idx: usize, answer: &(ReceiverClasses, ReceiverSource)) {
        if let Ok(slot) = SWEEP_RECEIVERS.read() {
            if let Some(memo) = slot.as_ref() {
                memo.answers.insert(Self::key(idx, instance, ref_idx), answer.clone());
            }
        }
    }

    /// Run `pass` once for analysis copy `instance` under `idx` while a
    /// sweep is open, the first asker running it and any other waiting for
    /// it; a no-op inside the pass itself and when no sweep is open. The
    /// pass resolves the copy's receivers through the memo, so afterwards
    /// every one of them is a lookup.
    pub fn file_pass(idx: &dyn CrossFileLookup, instance: u64, pass: impl FnOnce()) {
        if FILE_PASS_RUNNING.with(|r| r.get()) {
            return;
        }
        let once = {
            let Ok(slot) = SWEEP_RECEIVERS.read() else { return };
            let Some(memo) = slot.as_ref() else { return };
            let key = (idx.identity(), idx.resolution_epoch(), instance);
            let once = std::sync::Arc::clone(memo.files.entry(key).or_default().value());
            once
        };
        once.get_or_init(|| {
            crate::util::ghost_stats::count("sweep.receiver_file_pass");
            let _running = crate::util::hold::hold(&FILE_PASS_RUNNING, true);
            pass();
        });
    }
}

impl Drop for SweepReceivers {
    fn drop(&mut self) {
        if let Ok(mut slot) = SWEEP_RECEIVERS.write() {
            *slot = None;
        }
    }
}
