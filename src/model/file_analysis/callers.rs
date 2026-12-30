//! What the project's own calls pass a sub, for a person reading its body
//! (`docs/adr/callers-types.md`). `sub show { my ($bug) = @_; $bug->| }` says
//! nothing of `$bug`; the calls of `show` do. Another call may pass something
//! else, so what is told is always open.

use std::collections::HashMap;

use super::*;
use crate::model::witnesses::{stated_arguments, EnteredBy, ReadPoint, Reads, ReducedValue, ReducerRegistry};

/// A sub's body as the project's calls enter it. It answers with what a
/// person is shown (a label, completion items) and has no way to a type or a
/// class, so nothing that reports a problem can rest on what callers pass.
pub struct FromCallers<'a> {
    asker: &'a FileAnalysis,
    index: &'a dyn CrossFileLookup,
    entered: EnteredBy,
}

impl FromCallers<'_> {
    /// What the variable `name` holds at `at`.
    pub fn shown(&self, name: &str, at: ReadPoint) -> Option<Shown> {
        let t = self.asker.variable_type_entered(name, at, Some(self.index), Some(&self.entered), Reads::Whole)?;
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
        self.asker.written_receiver_entered(value, Some(self.index), Some(&self.entered))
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

    /// What the call `site` of `caller` passes.
    fn call(&mut self, caller: &Caller, site: &CallSite, index: &dyn CrossFileLookup) {
        let receiver = usize::from(site.runs.passes_a_receiver());
        for (nth, arg) in site.args.iter().enumerate() {
            let value = caller.value(arg.at, index);
            // Past what may give several values, or none, no place is known.
            // A call nothing types is read as the one value it is written as.
            let one = value.as_ref().map_or(arg.gives.is_one(), |t| Top::of(t.clone()).fills_one_place(arg.gives));
            if one || arg.gives == EntryGives::Call {
                self.at(nth + receiver, value.unwrap_or(InferredType::Unknown));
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

/// How many answers of other files one question of what callers pass works
/// out before it leaves the calls after unread, about a millisecond each. A
/// few names every class has (`update`, `login`) are called on hundreds of
/// objects, each to be typed to learn whether the call is the sub's own.
const ANSWERS_PER_QUESTION: u64 = 1_000;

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
        match self {
            Caller::Asker(f) => f.expr_type_whole(at, Some(index)),
            Caller::Held(m) => match ReducerRegistry::with_defaults().written_in(m, at, &m.analysis.bag_context(Some(index)), Reads::Whole) {
                ReducedValue::Type(t) => Some(t),
                ReducedValue::Effects(_) | ReducedValue::None => None,
            },
        }
    }

    /// The object written at `at`, as far as its classes go.
    fn object(&self, at: Span, index: &dyn CrossFileLookup) -> Option<Top> {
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
    /// none is known to.
    pub fn from_callers<'a>(&'a self, at: Point, index: &'a dyn CrossFileLookup) -> Option<FromCallers<'a>> {
        let (scope, sub) = self.sub_around(at)?;
        let target = Target { path: self.origin().map(crate::util::canonical_path::CanonicalPath::resolve), sub, package: sub.package.as_deref()? };
        let passed = crate::util::ghost_stats::timed("callers.ask", || self.passed_to(&target, index));
        if passed.0.is_empty() {
            return None;
        }
        let mut args = passed.joined(&self.type_order(Some(index)));
        for (arg, stated) in args.iter_mut().zip(stated_arguments(&self.witnesses, scope)) {
            *arg = stated;
        }
        Some(FromCallers { asker: self, index, entered: EnteredBy::new(sub.id, args) })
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

    /// What the project's calls of `target` pass it.
    fn passed_to(&self, target: &Target, index: &dyn CrossFileLookup) -> PassedIn {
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
            passed = crate::model::witnesses::ResolutionSession::apart(index, |worked_out| self.passed_by(&callers, target, index, worked_out));
        });
        passed
    }

    /// What the calls of `target` by `callers` pass it, as far as the work
    /// allowed for one question goes, and whether that stopped it.
    fn passed_by(&self, callers: &[(Caller, Vec<CallSite>)], target: &Target, index: &dyn CrossFileLookup, worked_out: &dyn Fn() -> u64) -> (PassedIn, bool) {
        let mut passed = PassedIn::default();
        let mut runs: HashMap<(String, bool), bool> = HashMap::new();
        // A call that names its sub first: which object it is on is a
        // question of its own.
        for on_an_object in [false, true] {
            for (caller, sites) in callers {
                for site in sites.iter().filter(|site| matches!(site.runs, CallRuns::On { .. }) == on_an_object) {
                    if worked_out() >= ANSWERS_PER_QUESTION {
                        crate::util::ghost_stats::count("callers.cut");
                        return (passed, true);
                    }
                    if self.site_runs(caller, &site.runs, target, index, &mut runs) {
                        passed.call(caller, site, index);
                    }
                }
            }
        }
        (passed, false)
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
                let Some(top) = caller.object(*at, index) else { return false };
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
            CalleeAt::Installed { .. } => false,
        }
    }
}
