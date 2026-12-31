//! What the project's own calls pass a sub, for a person reading its body
//! (`docs/adr/callers-types.md`). `sub show { my ($bug) = @_; $bug->| }` says
//! nothing of `$bug`; the calls of `show` do. Another call may pass something
//! else, so what is told is always open.

use std::collections::{BTreeSet, HashMap};

use rayon::prelude::*;

mod by_value;
mod reach;

use super::*;
use crate::model::witnesses::{stated_arguments, BodyRead, EnteredBy, ReadPoint, Reads, ReducedValue, ReducerRegistry};

/// A sub's body as the project's calls enter it. It answers with what a
/// person is shown (a label, completion items) and has no way to a type or a
/// class, so nothing that reports a problem can rest on what callers pass.
pub struct FromCallers<'a> {
    asker: &'a FileAnalysis,
    index: &'a dyn CrossFileLookup,
    /// Every sub around, the nearest first: a callback reads the variables of
    /// the sub it is written in.
    bodies: Vec<(ScopeId, Target<'a>)>,
}

impl FromCallers<'_> {
    /// What the variable `name` holds at `at`.
    pub fn shown(&self, name: &str, at: ReadPoint) -> Option<Shown> {
        let place = Place::variable(self.asker.variable_binding_of(name, at.at, self.asker.scope_at(at.at)?).0);
        let entered = self.entered(&[BodyRead::Place { place: &place, at }])?;
        let t = self.asker.place_type_entered(&place, at, Some(self.index), Some(&entered), Reads::Whole)?;
        self.asker.shown(t, Some(self.index))
    }

    /// The members of the object written at `receiver`.
    pub fn members(&self, receiver: &WrittenReceiver) -> Vec<CompletionCandidate> {
        let classes = self.written(receiver).map(|t| self.asker.dispatch_classes_of(&t, Some(self.index))).filter(|classes| !classes.is_empty());
        classes.map(|classes| self.asker.complete_methods(Some(&classes), Some(self.index))).unwrap_or_default()
    }

    /// The keys of the hash written at `hash`, or of the one it refers to.
    pub fn keys(&self, hash: &WrittenReceiver) -> Vec<CompletionCandidate> {
        self.written(hash).map(|t| self.asker.complete_keys_of(&t, Some(self.index))).unwrap_or_default()
    }

    fn written(&self, value: &WrittenReceiver) -> Option<InferredType> {
        let mut reads = vec![BodyRead::Expr(value.span)];
        let scope = self.asker.scope_at(value.span.start)?;
        let at = self.asker.read_at(value.span).unwrap_or(ReadPoint::position(value.span.start));
        let named = value.invocant.as_name().map(|name| Place::variable(self.asker.variable_binding_of(name, at.at, scope).0));
        reads.extend(named.iter().chain(value.invocant.place()).map(|place| BodyRead::Place { place, at }));
        let entered = self.entered(&reads)?;
        self.asker.written_receiver_entered(value, Some(self.index), Some(&entered))
    }

    /// The body as the project's calls enter it, with the arguments that
    /// `reads` turn on; `None` where they turn on none a call passes.
    fn entered(&self, reads: &[BodyRead]) -> Option<EnteredBy> {
        crate::util::ghost_stats::timed("callers.ask", || self.bodies.iter().find_map(|(scope, target)| self.entered_at(*scope, target, reads)))
    }

    fn entered_at(&self, scope: ScopeId, target: &Target, reads: &[BodyRead]) -> Option<EnteredBy> {
        let stated = stated_arguments(&self.asker.witnesses, scope);
        let passed = self.asker.passed_to(target, self.index, &[], &|places| {
            let ctx = self.asker.bag_context(Some(self.index));
            let read = |read: &BodyRead| ReducerRegistry::with_defaults().arguments_read(&self.asker.witnesses, &ctx, *read, target.sub.id, places, &stated);
            reads.iter().flat_map(read).collect()
        });
        passed.enters(target.sub.id, stated, &self.asker.type_order(Some(self.index)))
    }
}

/// The sub whose callers are asked for.
#[derive(Clone)]
struct Target<'a> {
    /// The asker's file, spelled as the index spells one.
    path: Option<crate::util::canonical_path::CanonicalPath>,
    sub: &'a Symbol,
    package: &'a str,
}

impl Target<'_> {
    /// Whether a call can name it.
    fn has_a_name(&self) -> bool {
        !self.sub.flags.contains(SymbolFlags::ANONYMOUS)
    }

    /// Whether this is the sub `other` is.
    fn is(&self, other: &Target) -> bool {
        self.sub.id == other.sub.id && self.path == other.path
    }

    /// How many arguments its body names.
    fn places(&self) -> usize {
        match &self.sub.detail {
            SymbolDetail::Sub { params, .. } => params.len(),
            _ => 0,
        }
    }
}

/// How many subs one question of what callers pass goes through: a helper is
/// called for its callback, a sub for the one it hands its `@_` on to.
const SUBS_PER_QUESTION: usize = 4;

/// What calls pass a sub, by place in `@_`: every value met at one, once.
#[derive(Default)]
struct PassedIn(Vec<Vec<InferredType>>);

impl PassedIn {
    fn at(&mut self, place: usize, t: InferredType) {
        self.0.resize_with(self.0.len().max(place + 1), Vec::new);
        if !self.0[place].contains(&t) {
            self.0[place].push(t);
        }
    }

    /// `sub` entered by these, but for what its body `stated` of them; `None`
    /// where no call passes any.
    fn enters(self, sub: SymbolId, stated: Vec<InferredType>, order: &dyn TypeOrder) -> Option<EnteredBy> {
        if self.0.is_empty() {
            return None;
        }
        let mut args = self.joined(order);
        for (arg, stated) in args.iter_mut().zip(stated) {
            *arg = stated;
        }
        Some(EnteredBy::new(sub, args))
    }

    /// Each place's values as one, open: another call may pass anything.
    fn joined(self, order: &dyn TypeOrder) -> Vec<InferredType> {
        // All at once: a join by twos past its width starts afresh at the
        // next call, and the answer would turn on the order of the calls.
        let one = |all: &[InferredType]| join_all(all, order).unwrap_or(InferredType::Unknown);
        self.0.iter().map(|all| one(&[one(all), InferredType::Unknown])).collect()
    }
}

/// What one call passes, each value with its place in `@_`.
type PassedAt = Vec<(usize, InferredType)>;

/// Who types what is written at a place: a whole value, and as far as its
/// kind goes.
struct Typing<'t> {
    value: &'t dyn Fn(Span) -> Option<InferredType>,
    kind: &'t dyn Fn(Span) -> Option<Top>,
}

/// What `args`, past the `ahead` values passed before them, are at the places
/// `wanted`.
fn passed_at(args: &[SiteArg], ahead: usize, wanted: &BTreeSet<usize>, typing: &Typing) -> PassedAt {
    let mut passed = Vec::new();
    let last = wanted.last().map_or(0, |last| last + 1);
    for (nth, arg) in args.iter().enumerate().take(last.saturating_sub(ahead)) {
        let place = nth + ahead;
        if !wanted.contains(&place) {
            // Of one nobody asks for, how many places it fills.
            match arg.gives.is_one() || (typing.kind)(arg.at).is_some_and(|t| t.fills_one_place(arg.gives)) {
                true => continue,
                false => break,
            }
        }
        let value = (typing.value)(arg.at);
        // Past what may give several values, or none, no place is known.
        // A call nothing types is read as the one value it is written as.
        let one = value.as_ref().map_or(arg.gives.is_one(), |t| Top::of(t.clone()).fills_one_place(arg.gives));
        if one || arg.gives == EntryGives::Call {
            passed.push((place, value.unwrap_or(InferredType::Unknown)));
        }
        if !one {
            break;
        }
    }
    passed
}

/// What `CrossFileLookup::with_callers` hands the files that call a name to:
/// the index every core may ask at once, the files with their calls, and what
/// those calls were found to pass so far.
pub type ReadCallers<'a> = dyn FnMut(&(dyn CrossFileLookup + Sync), Vec<(std::sync::Arc<CachedModule>, Vec<CallSite>)>, &KeptCalls) + 'a;

/// What the values written at the calls of one name were typed as. The index
/// keeps it for the name last asked about, until anything in it moves
/// (`ModuleIndex::kept_calls`).
#[derive(Default)]
pub struct KeptCalls {
    /// In the files the index holds.
    held: Typed<crate::util::canonical_path::CanonicalPath>,
    /// In the asker's file as it was last asked in: an edit makes another bag.
    own: std::sync::Mutex<(crate::model::witnesses::BagId, std::sync::Arc<Typed<()>>)>,
}

impl KeptCalls {
    fn own(&self, asker: &FileAnalysis) -> std::sync::Arc<Typed<()>> {
        let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        let now = asker.witnesses.id();
        // Two bags nobody named can't be told apart.
        if now == crate::model::witnesses::BagId::Unnamed || own.0 != now {
            *own = (now, Default::default());
        }
        own.1.clone()
    }
}

/// Values by the file `F` and the place they are written at.
struct Typed<F> {
    values: dashmap::DashMap<(F, Span), Option<InferredType>>,
    kinds: dashmap::DashMap<(F, Span), Option<Top>>,
    /// What the calls nobody spells out pass a sub of the asker's file, by the
    /// places asked for (`by_value`).
    handed: dashmap::DashMap<(SymbolId, BTreeSet<usize>), PassedAt>,
}

impl<F: Eq + std::hash::Hash> Default for Typed<F> {
    fn default() -> Self {
        Typed { values: Default::default(), kinds: Default::default(), handed: Default::default() }
    }
}

/// How many calls one question of what callers pass reads. Only a name most
/// classes have (`new`) is called more often, and each call on an object is
/// typed to learn whether it runs the sub. The calls are counted, not the work
/// they take: what the server remembers changes the work and not the count.
const CALLS_PER_QUESTION: usize = 500;

/// How many calls of one file are read one after the other, sharing what they
/// work out: a file's calls share receivers and what came before them. Each
/// such run is a piece of work for one core.
const CALLS_PER_RUN: usize = 32;

/// The file a call is written in: the asker's as it stands, or one the index
/// holds, whose stored equations answer for it.
#[derive(Clone)]
enum Caller<'a> {
    Asker(&'a FileAnalysis, std::sync::Arc<Typed<()>>),
    Held(std::sync::Arc<CachedModule>, &'a Typed<crate::util::canonical_path::CanonicalPath>),
}

impl Caller<'_> {
    fn file(&self) -> &FileAnalysis {
        match self {
            Caller::Asker(f, _) => f,
            Caller::Held(m, _) => &m.analysis,
        }
    }

    fn value(&self, at: Span, index: &dyn CrossFileLookup) -> Option<InferredType> {
        let typed = |ask: &dyn Fn() -> Option<InferredType>| {
            crate::util::ghost_stats::count("callers.arguments_typed");
            ask()
        };
        match self {
            Caller::Asker(f, kept) => kept_or(&kept.values, ((), at), || typed(&|| f.expr_type_whole(at, Some(index)))),
            Caller::Held(m, kept) => kept_or(&kept.values, (m.path.clone(), at), || {
                typed(&|| match ReducerRegistry::with_defaults().written_in(m, at, &m.analysis.bag_context(Some(index)), Reads::Whole) {
                    ReducedValue::Type(t) => Some(t),
                    ReducedValue::Effects(_) | ReducedValue::None => None,
                })
            }),
        }
    }

    /// What its call `site` passes at the places `wanted`.
    fn passes(&self, site: &CallSite, wanted: &BTreeSet<usize>, index: &dyn CrossFileLookup) -> PassedAt {
        let typing = Typing { value: &|at| self.value(at, index), kind: &|at| self.kind(at, index) };
        passed_at(&site.args, usize::from(site.runs.passes_a_receiver()), wanted, &typing)
    }

    /// The value written at `at`, as far as its classes go.
    fn kind(&self, at: Span, index: &dyn CrossFileLookup) -> Option<Top> {
        match self {
            Caller::Asker(f, kept) => kept_or(&kept.kinds, ((), at), || f.expr_kind(at, Some(index))),
            Caller::Held(m, kept) => kept_or(&kept.kinds, (m.path.clone(), at), || Top::kind_written_in(m, at, index)),
        }
    }
}

/// What `kept` holds of the value written at `at`, asked now where it holds
/// nothing. Nothing is locked while it is asked.
fn kept_or<K: Eq + std::hash::Hash, T: Clone>(kept: &dashmap::DashMap<K, Option<T>>, at: K, ask: impl FnOnce() -> Option<T>) -> Option<T> {
    if let Some(held) = kept.get(&at) {
        return held.clone();
    }
    let answer = ask();
    kept.insert(at, answer.clone());
    answer
}

/// Whether the callers of a sub may say more of a value its own body reads
/// as `t`: one nothing types, one that may be something else too, or a
/// container whose contents are not all known.
pub fn callers_may_say_more(t: Option<&InferredType>) -> bool {
    t.is_none_or(|t| !t.is_known() || t.receiver_is_open() || t.is_open_container())
}

impl FileAnalysis {
    /// The body `at` is in, as the project's own calls enter it; `None` where
    /// no sub with a name is around.
    pub fn from_callers<'a>(&'a self, at: Point, index: &'a dyn CrossFileLookup) -> Option<FromCallers<'a>> {
        let bodies: Vec<_> = self.subs_around(at).filter_map(|sub| Some((self.find_body_scope(sub)?, self.target(sub)))).collect();
        (!bodies.is_empty()).then_some(FromCallers { asker: self, index, bodies })
    }

    fn target<'a>(&'a self, sub: &'a Symbol) -> Target<'a> {
        let path = self.origin().map(crate::util::canonical_path::CanonicalPath::resolve);
        Target { path, sub, package: sub.package.as_deref().or(self.names().root_package.as_deref()).unwrap_or_default() }
    }

    /// The subs `at` is in, the nearest first.
    fn subs_around(&self, at: Point) -> impl Iterator<Item = &Symbol> + '_ {
        let scopes = std::iter::successors(self.scope_at(at), |id| self.scopes[id.0 as usize].parent);
        scopes.filter_map(|id| self.scopes[id.0 as usize].owner).map(|sub| self.symbol(sub)).filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method))
    }

    /// What the project's calls of `target` pass it at the places `wanted`
    /// names, told how many the longest of them fills. `through`: the subs the
    /// question came through.
    fn passed_to(&self, target: &Target, index: &dyn CrossFileLookup, through: &[&Target], wanted: &dyn Fn(usize) -> BTreeSet<usize>) -> PassedIn {
        let mut passed = PassedIn::default();
        if through.len() >= SUBS_PER_QUESTION || through.iter().any(|t| t.is(target)) {
            return passed;
        }
        let own = self.call_sites().remove(&target.sub.name).filter(|_| target.has_a_name());
        // `main` is one package per program.
        let program = (Some(target.package) == self.names().root_package.as_deref()).then(|| target.path.as_ref().and_then(|own| index.program_of(self, own)));
        let runs_with = |caller: &CachedModule| {
            let apart = program.as_ref().is_some_and(|p| !p.as_ref().is_some_and(|p| p.runs(&caller.path)));
            target.path.as_ref() != Some(&caller.path) && !apart
        };
        index.with_callers(&target.sub.name, &mut |index, held, kept| {
            // The likeliest first: the sub's own file, then the files that
            // name its package.
            let key = crate::model::conventions::name_match_key(target.package, self.names());
            let naming: std::collections::HashSet<_> = index.ref_candidate_paths(&[key]).into_iter().collect();
            let mut held: Vec<_> = held.into_iter().filter(|(caller, _)| target.has_a_name() && runs_with(caller)).collect();
            held.sort_by_key(|(caller, _)| !naming.contains(&caller.path));
            let callers: Vec<_> = own.iter().map(|sites| (Caller::Asker(self, kept.own(self)), sites.clone())).chain(held.into_iter().map(|(c, sites)| (Caller::Held(c, &kept.held), sites))).collect();
            let longest = callers.iter().flat_map(|(_, sites)| sites).map(CallSite::places).max().unwrap_or(0).max(target.places());
            let wanted = wanted(longest);
            if wanted.is_empty() {
                return;
            }
            let by_name = self.passed_by(&callers, target, &wanted, index);
            let mut through = through.to_vec();
            through.push(target);
            let handed = || by_value::Handed { home: self, target, index, wanted: &wanted, through: &through }.passed(&callers);
            // What a question that came through other subs is told stops at
            // those, so it is no answer to the next one.
            let by_value = match &through[..] {
                [_] => {
                    let (own, asked) = (kept.own(self), (target.sub.id, wanted.clone()));
                    let known = own.handed.get(&asked).map(|known| known.clone());
                    known.unwrap_or_else(|| {
                        let passed = handed();
                        own.handed.insert(asked, passed.clone());
                        passed
                    })
                }
                _ => handed(),
            };
            for (place, t) in by_name.into_iter().chain(by_value) {
                passed.at(place, t);
            }
        });
        passed
    }

    /// What the first `CALLS_PER_QUESTION` calls of `target` by `callers` that
    /// reach a place `wanted` names pass it there. A call that names its sub
    /// goes first: which object a call is on is a question of its own.
    fn passed_by(&self, callers: &[(Caller, Vec<CallSite>)], target: &Target, wanted: &BTreeSet<usize>, index: &(dyn CrossFileLookup + Sync)) -> PassedAt {
        let first = wanted.first().copied().unwrap_or(0);
        let calls = |on_an_object: bool| {
            let every = callers.iter().flat_map(|(caller, sites)| sites.iter().map(move |site| (caller, site)));
            every.filter(move |(_, site)| matches!(site.runs, CallRuns::On { .. }) == on_an_object && site.places() > first)
        };
        let asked: Vec<_> = calls(false).chain(calls(true)).take(CALLS_PER_QUESTION).collect();
        let same_file = |(a, _): &(&Caller, &CallSite), (b, _): &(&Caller, &CallSite)| std::ptr::eq(*a, *b);
        let runs: Vec<_> = asked.chunk_by(same_file).flat_map(|calls| calls.chunks(CALLS_PER_RUN)).collect();
        // One memo for a run. It keeps whole answers alone, where a session's
        // turn on what it was asked before, so each call has a session of its
        // own.
        let run = |run: &[(&Caller, &CallSite)]| -> Vec<PassedAt> {
            let _memo = crate::model::witnesses::FoldMemoScope::for_request(index);
            let mut runs = HashMap::new();
            let read = |(caller, site): &(&Caller, &CallSite)| {
                crate::model::witnesses::ResolutionSession::apart(index, || match self.site_runs(caller, &site.runs, target, index, &mut runs) {
                    true => caller.passes(site, wanted, index),
                    false => Vec::new(),
                })
            };
            run.iter().map(read).collect()
        };
        runs.into_par_iter().flat_map_iter(run).flatten_iter().collect()
    }

    /// Whether the call `runs` names runs `target`, or may.
    fn site_runs(&self, caller: &Caller, runs: &CallRuns, target: &Target, index: &dyn CrossFileLookup, known: &mut HashMap<(String, bool), bool>) -> bool {
        let file = caller.file();
        let idx = Some(index);
        // The file a call is written in declares the target only where it is
        // the asker's.
        let is_target = |at: &CalleeAt| match (caller, at) {
            (Caller::Held(..), CalleeAt::Here(_)) => false,
            _ => self.names_target(at, target),
        };
        let mut on = |class: &str, exact: bool| {
            *known.entry((class.to_string(), exact)).or_insert_with(|| {
                let there = |class: &str| self.member_at(class, &target.sub.name, idx).is_some_and(|at| self.names_target(&at, target));
                there(class) || !exact && self.descendants(class, idx).iter().any(|below| there(below))
            })
        };
        match runs {
            CallRuns::Taken { .. } | CallRuns::Dispatched { .. } => false,
            CallRuns::Here { package, name } => matches!(caller, Caller::Asker(..)) && **package == *target.package && **name == *target.sub.name,
            CallRuns::Written { package, name } => file.packaged_callee(package, name, idx).at.is_some_and(|at| is_target(&at)),
            CallRuns::Bare { package, name } => file.elsewhere_callee(name, ImportScope::in_package(package), None, idx).and_then(|c| c.at).is_some_and(|at| is_target(&at)),
            CallRuns::From { class, .. } => on(class, true),
            CallRuns::Above { class, .. } => parents_of(class, &file.packages, idx, &file.plugin.rails).iter().any(|parent| on(parent, true)),
            CallRuns::On { on: at, .. } => {
                let Some(top) = caller.kind(*at, index) else { return false };
                let exact = top.exact_class().is_some();
                top.classes(&file.bag_context(idx)).anywhere().any(|class| on(class, exact))
            }
        }
    }

    /// Whether `at`, asked of this file, is `target`.
    fn names_target(&self, at: &CalleeAt, target: &Target) -> bool {
        match at {
            CalleeAt::Here(id) => *id == target.sub.id,
            CalleeAt::There(at) => at.package.as_deref() == Some(target.package) && at.name == target.sub.name && target.path.as_ref() == Some(&at.module.path),
            CalleeAt::Installed { .. } | CalleeAt::Root(_) => false,
        }
    }
}
