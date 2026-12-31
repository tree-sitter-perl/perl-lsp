//! What the project's own calls pass a sub, for a person reading its body
//! (`docs/adr/callers-types.md`). `sub show { my ($bug) = @_; $bug->| }` says
//! nothing of `$bug`; the calls of `show` do. Another call may pass something
//! else, so what is told is always open.

use std::collections::{BTreeSet, HashMap};

use super::*;
use crate::model::witnesses::{stated_arguments, BodyRead, EnteredBy, ReadPoint, Reads, ReducedValue, ReducerRegistry};

/// A sub's body as the project's calls enter it. It answers with what a
/// person is shown (a label, completion items) and has no way to a type or a
/// class, so nothing that reports a problem can rest on what callers pass.
pub struct FromCallers<'a> {
    asker: &'a FileAnalysis,
    index: &'a dyn CrossFileLookup,
    scope: ScopeId,
    target: Target<'a>,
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
        crate::util::ghost_stats::timed("callers.ask", || {
            let stated = stated_arguments(&self.asker.witnesses, self.scope);
            let passed = self.asker.passed_to(&self.target, self.index, &|places| {
                let ctx = self.asker.bag_context(Some(self.index));
                let read = |read: &BodyRead| ReducerRegistry::with_defaults().arguments_read(&self.asker.witnesses, &ctx, *read, self.target.sub.id, places, &stated);
                reads.iter().flat_map(read).collect()
            });
            if passed.0.is_empty() {
                return None;
            }
            let mut args = passed.joined(&self.asker.type_order(Some(self.index)));
            for (arg, stated) in args.iter_mut().zip(stated) {
                *arg = stated;
            }
            Some(EnteredBy::new(self.target.sub.id, args))
        })
    }
}

/// The sub whose callers are asked for.
struct Target<'a> {
    /// The asker's file, spelled as the index spells one.
    path: Option<crate::util::canonical_path::CanonicalPath>,
    sub: &'a Symbol,
    package: &'a str,
}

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

    /// What the call `site` of `caller` passes at the places `wanted`.
    fn call(&mut self, caller: &Caller, site: &CallSite, wanted: &BTreeSet<usize>, index: &dyn CrossFileLookup) {
        let receiver = usize::from(site.runs.passes_a_receiver());
        let last = wanted.last().map_or(0, |last| last + 1);
        for (nth, arg) in site.args.iter().enumerate().take(last.saturating_sub(receiver)) {
            let place = nth + receiver;
            if !wanted.contains(&place) {
                // Of one nobody asks for, how many places it fills.
                match arg.gives.is_one() || caller.kind(arg.at, index).is_some_and(|t| t.fills_one_place(arg.gives)) {
                    true => continue,
                    false => break,
                }
            }
            let value = caller.value(arg.at, index);
            // Past what may give several values, or none, no place is known.
            // A call nothing types is read as the one value it is written as.
            let one = value.as_ref().map_or(arg.gives.is_one(), |t| Top::of(t.clone()).fills_one_place(arg.gives));
            if one || arg.gives == EntryGives::Call {
                self.at(place, value.unwrap_or(InferredType::Unknown));
            }
            if !one {
                break;
            }
        }
    }

    /// Each place's values as one, open: another call may pass anything.
    fn joined(self, order: &dyn TypeOrder) -> Vec<InferredType> {
        // All at once: a join by twos past its width starts afresh at the
        // next call, and the answer would turn on the order of the calls.
        let one = |all: &[InferredType]| join_all(all, order).unwrap_or(InferredType::Unknown);
        self.0.iter().map(|all| one(&[one(all), InferredType::Unknown])).collect()
    }
}

/// What `CrossFileLookup::with_callers` hands the files that call a name to.
pub type ReadCallers<'a> = dyn FnMut(&dyn CrossFileLookup, Vec<(std::sync::Arc<CachedModule>, Vec<CallSite>)>) + 'a;

/// How many calls one question of what callers pass reads. Only a name most
/// classes have (`new`) is called more often, and each call on an object is
/// typed to learn whether it runs the sub. The calls are counted, not the work
/// they take: what the server remembers changes the work and not the count.
const CALLS_PER_QUESTION: usize = 500;

/// The file a call is written in: the asker's as it stands, or one the index
/// holds, whose stored equations answer for it.
#[derive(Clone)]
enum Caller<'a> {
    Asker(&'a FileAnalysis),
    Held(std::sync::Arc<CachedModule>),
}

impl Caller<'_> {
    fn file(&self) -> &FileAnalysis {
        match self {
            Caller::Asker(f) => f,
            Caller::Held(m) => &m.analysis,
        }
    }

    fn value(&self, at: Span, index: &dyn CrossFileLookup) -> Option<InferredType> {
        crate::util::ghost_stats::count("callers.arguments_typed");
        match self {
            Caller::Asker(f) => f.expr_type_whole(at, Some(index)),
            Caller::Held(m) => match ReducerRegistry::with_defaults().written_in(m, at, &m.analysis.bag_context(Some(index)), Reads::Whole) {
                ReducedValue::Type(t) => Some(t),
                ReducedValue::Effects(_) | ReducedValue::None => None,
            },
        }
    }

    /// The value written at `at`, as far as its classes go.
    fn kind(&self, at: Span, index: &dyn CrossFileLookup) -> Option<Top> {
        match self {
            Caller::Asker(f) => f.expr_kind(at, Some(index)),
            Caller::Held(m) => Top::kind_written_in(m, at, index),
        }
    }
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
        let (scope, sub) = self.sub_around(at)?;
        let target = Target { path: self.origin().map(crate::util::canonical_path::CanonicalPath::resolve), sub, package: sub.package.as_deref()? };
        Some(FromCallers { asker: self, index, scope, target })
    }

    /// The nearest named sub `at` is in, and its scope: a callback written in
    /// it reads its variables too.
    fn sub_around(&self, at: Point) -> Option<(ScopeId, &Symbol)> {
        let named = |id| {
            let s = self.symbol(id);
            matches!(s.kind, SymKind::Sub | SymKind::Method) && !s.flags.contains(SymbolFlags::ANONYMOUS)
        };
        let sub = owning_callable_where(&self.scopes, self.scope_at(at), named)?;
        let sub = self.symbol(sub);
        Some((self.find_body_scope(sub)?, sub))
    }

    /// What the project's calls of `target` pass it at the places `wanted`
    /// names, told how many the longest of them fills.
    fn passed_to(&self, target: &Target, index: &dyn CrossFileLookup, wanted: &dyn Fn(usize) -> BTreeSet<usize>) -> PassedIn {
        let own = self.call_sites().remove(&target.sub.name).map(|sites| (Caller::Asker(self), sites));
        // `main` is one package per program.
        let program = (Some(target.package) == self.names().root_package.as_deref()).then(|| target.path.as_ref().and_then(|own| index.program_of(self, own)));
        let runs_with = |caller: &CachedModule| {
            let apart = program.as_ref().is_some_and(|p| !p.as_ref().is_some_and(|p| p.runs(&caller.path)));
            target.path.as_ref() != Some(&caller.path) && !apart
        };
        let mut passed = PassedIn::default();
        index.with_callers(&target.sub.name, &mut |index, held| {
            // The likeliest first: the sub's own file, then the files that
            // name its package.
            let key = crate::model::conventions::name_match_key(target.package, self.names());
            let naming: std::collections::HashSet<_> = index.ref_candidate_paths(&[key]).into_iter().collect();
            let mut held: Vec<_> = held.into_iter().filter(|(caller, _)| runs_with(caller)).collect();
            held.sort_by_key(|(caller, _)| !naming.contains(&caller.path));
            let callers: Vec<_> = own.iter().map(|(c, sites)| (c.clone(), sites.clone())).chain(held.into_iter().map(|(c, sites)| (Caller::Held(c), sites))).collect();
            let longest = callers.iter().flat_map(|(_, sites)| sites).map(CallSite::places).max().unwrap_or(0);
            let wanted = wanted(longest);
            if wanted.is_empty() {
                return;
            }
            // One memo for all of them: calls of one name share receivers. It
            // keeps whole answers alone, where a session's turn on what it
            // was asked before, so each call has a session of its own.
            let _memo = crate::model::witnesses::FoldMemoScope::for_request(index);
            passed = self.passed_by(&callers, target, &wanted, index);
        });
        passed
    }

    /// What the first `CALLS_PER_QUESTION` calls of `target` by `callers` that
    /// reach a place `wanted` names pass it there. A call that names its sub goes first: which object a call is on is a
    /// question of its own.
    fn passed_by(&self, callers: &[(Caller, Vec<CallSite>)], target: &Target, wanted: &BTreeSet<usize>, index: &dyn CrossFileLookup) -> PassedIn {
        let mut passed = PassedIn::default();
        let first = wanted.first().copied().unwrap_or(0);
        let mut runs: HashMap<(String, bool), bool> = HashMap::new();
        let calls = |on_an_object: bool| {
            let every = callers.iter().flat_map(|(caller, sites)| sites.iter().map(move |site| (caller, site)));
            every.filter(move |(_, site)| matches!(site.runs, CallRuns::On { .. }) == on_an_object && site.places() > first)
        };
        for (caller, site) in calls(false).chain(calls(true)).take(CALLS_PER_QUESTION) {
            crate::model::witnesses::ResolutionSession::apart(index, || {
                if self.site_runs(caller, &site.runs, target, index, &mut runs) {
                    passed.call(caller, site, wanted, index);
                }
            });
        }
        passed
    }

    /// Whether the call `runs` names runs `target`, or may.
    fn site_runs(&self, caller: &Caller, runs: &CallRuns, target: &Target, index: &dyn CrossFileLookup, known: &mut HashMap<(String, bool), bool>) -> bool {
        let file = caller.file();
        let idx = Some(index);
        // The file a call is written in declares the target only where it is
        // the asker's.
        let is_target = |at: &CalleeAt| match (caller, at) {
            (Caller::Held(_), CalleeAt::Here(_)) => false,
            _ => self.names_target(at, target),
        };
        let mut on = |class: &str, exact: bool| {
            *known.entry((class.to_string(), exact)).or_insert_with(|| {
                let there = |class: &str| self.member_at(class, &target.sub.name, idx).is_some_and(|at| self.names_target(&at, target));
                there(class) || !exact && self.descendants(class, idx).iter().any(|below| there(below))
            })
        };
        match runs {
            CallRuns::Here { package, name } => matches!(caller, Caller::Asker(_)) && **package == *target.package && **name == *target.sub.name,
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
