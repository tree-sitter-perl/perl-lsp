//! The calls that run a sub nobody names there: through a value that holds
//! it, by a framework it was handed to, under a name it was registered as.
//!
//! Every way starts where the sub is taken as a value (`\&show`, `sub {…}`),
//! so only the files that take it are read whole: a named sub's are found by
//! its row (`CallRuns::Taken`), its own file's too, and an unnamed one is taken
//! in its own file alone.

use super::reach::Reach;
use super::*;
use crate::model::witnesses::{CallArg, Callee as Called, Composite, ListEntry, PassedIn as Contract, RunsWith, Witness, WitnessAttachment, WitnessPayload};
use std::sync::Arc;

/// What a sub is passed by the calls it is handed over to.
pub(super) struct Handed<'a> {
    /// The file `target` is in.
    pub home: &'a FileAnalysis,
    pub target: &'a Target<'a>,
    pub index: &'a (dyn CrossFileLookup + Sync),
    pub wanted: &'a BTreeSet<usize>,
    /// The subs asked for so far, `target` the last.
    pub through: &'a [&'a Target<'a>],
}

/// A file with its witnesses, to read its calls off.
#[derive(Clone)]
enum Whole<'a> {
    Home(&'a FileAnalysis),
    Held(Arc<FileAnalysis>),
}

impl std::ops::Deref for Whole<'_> {
    type Target = FileAnalysis;
    fn deref(&self) -> &FileAnalysis {
        match self {
            Whole::Home(f) => f,
            Whole::Held(f) => f,
        }
    }
}

/// A sub's body as one call that hands `target` over enters it.
struct Body<'e> {
    span: Span,
    entered: &'e EnteredBy,
}

/// What a dispatch must name to run a handler.
struct Handler<'h> {
    name: &'h str,
    owner: &'h HandlerOwner,
    class: Option<String>,
    qualifier: Option<String>,
}

impl Handed<'_> {
    /// What it is passed at the places `wanted`; `callers` are the calls and
    /// the takings of its name.
    pub fn passed(&self, callers: &[(Caller, Vec<CallSite>)]) -> PassedAt {
        let taken = |site: &CallSite| matches!(&site.runs, CallRuns::Taken { package, .. } if **package == *self.target.package);
        let at_home = !self.target.has_a_name() || callers.iter().any(|(c, sites)| matches!(c, Caller::Asker(..)) && sites.iter().any(taken));
        let takes: Vec<_> = callers.iter().filter(|(c, sites)| matches!(c, Caller::Held(..)) && sites.iter().any(taken)).map(|(c, _)| c).collect();
        let hands_on: Vec<_> = callers.iter().flat_map(|(c, sites)| sites.iter().filter_map(move |s| Some((c, s, s.hands_on?)))).collect();
        let in_file = |file: Whole| {
            let mut out = Vec::new();
            self.asked(|| self.runs_in(&file, None, 0, &mut out));
            out
        };
        let hands = |(caller, site, at): (&Caller, &CallSite, Span)| {
            let mut out = Vec::new();
            self.asked(|| {
                if self.home.site_runs(caller, &site.runs, self.target, self.index, &mut HashMap::new()) {
                    let file = self.whole(caller);
                    let args = file.witnesses.for_attachment(&WitnessAttachment::Expr(at)).into_iter().find_map(written_args);
                    let ahead = usize::from(site.runs.passes_a_receiver());
                    self.hands_on(&file, args.unwrap_or_default(), ahead, at, &mut out);
                }
            });
            out
        };
        let mut out = if at_home { in_file(Whole::Home(self.home)) } else { Vec::new() };
        out.extend(takes.into_par_iter().take(CALLS_PER_QUESTION).flat_map_iter(|c| in_file(self.whole(c))).collect::<Vec<_>>());
        out.extend(hands_on.into_par_iter().take(CALLS_PER_QUESTION).flat_map_iter(hands).collect::<Vec<_>>());
        out
    }

    fn whole<'c>(&self, caller: &Caller<'c>) -> Whole<'c> {
        match caller {
            Caller::Asker(f, _) => Whole::Home(f),
            Caller::Held(m, _) => Whole::Held(self.index.bag_present(m)),
        }
    }

    /// `ask` under one memo, in a session of its own (`ResolutionSession::apart`).
    fn asked(&self, ask: impl FnOnce()) {
        let _memo = crate::model::witnesses::FoldMemoScope::for_request(self.index);
        crate::model::witnesses::ResolutionSession::apart(self.index, ask)
    }

    /// Whether `t` is `target`, or may be.
    fn holds(&self, t: &InferredType) -> bool {
        t.receiver_arms().iter().any(|arm| match arm.held_callable() {
            Some(HeldCallable::Written(held)) => self.home.witnesses.here(held) == Some(self.target.sub.id),
            Some(HeldCallable::Named { package, name }) => self.target.has_a_name() && package == self.target.package && name == self.target.sub.name,
            None => false,
        })
    }

    /// Whether the value at `att` of `file` may be `target`.
    fn may_hold(&self, file: &FileAnalysis, att: &WitnessAttachment, entered: Option<&EnteredBy>) -> bool {
        let WitnessAttachment::Expr(at) = att else { return false };
        file.expr_type_entered(*at, Some(self.index), entered, Reads::Kind).is_some_and(|t| self.holds(&t))
    }

    /// Whether the argument written at `at` is `target`, or a name it may be
    /// held under: what else a call is passed is not typed to find out.
    fn passes_it(&self, file: &FileAnalysis, at: Span, entered: Option<&EnteredBy>) -> bool {
        let att = WitnessAttachment::Expr(at);
        file.witnesses.for_attachment(&att).into_iter().any(|w| match &w.payload {
            WitnessPayload::InferredType(t) => self.holds(t.handed_on()),
            WitnessPayload::Edge(WitnessAttachment::Variable { .. } | WitnessAttachment::Place(_)) => self.may_hold(file, &att, entered),
            _ => false,
        })
    }

    /// What `target` is passed by what `file` states: all of it, or the
    /// `body` in it that a call handing `target` over runs. `deep`: how many
    /// such calls are under way.
    fn runs_in(&self, file: &Whole, body: Option<&Body>, deep: usize, out: &mut PassedAt) {
        let entered = body.map(|b| b.entered);
        // A body entered with `target` holds it from its first line, by its
        // arguments; what a file takes it into is found by its syntax first.
        let reach = body.is_none().then(|| Reach::from(file, &|t| self.holds(t)));
        let reached = |att: &_, w: &Witness| reach.as_ref().is_none_or(|r| r.holds(att, w.span.start));
        let mut seen = std::collections::HashSet::new();
        for w in file.witnesses.all().iter().filter(|w| body.is_none_or(|b| contains_point(&b.span, w.span.start))) {
            match &w.payload {
                WitnessPayload::PassedIn(contract) if reached(&contract.value, w) => self.by_contract(file, w, contract, out),
                WitnessPayload::PassedIn(_) => {}
                WitnessPayload::RunsWith(runs) if body.is_none() && reached(&runs.value, w) => self.beside(file, runs, out),
                WitnessPayload::Invoke { callee: Called::Runs(value), .. } if body.is_none() && reached(value, w) => {
                    if let WitnessAttachment::Symbol(sub) = &w.attachment {
                        if self.may_hold(file, value, None) {
                            self.under_its_name(file, *sub, value, out);
                        }
                    }
                }
                _ => {
                    let Some((counted, args)) = file.counted(w) else { continue };
                    // One call is stated at its ref and at its expression.
                    if !seen.insert(w.span) {
                        continue;
                    }
                    match counted {
                        Counted::ByValue(value, on) if reached(value, w) && self.may_hold(file, value, entered) => {
                            let ahead = usize::from(on.is_some());
                            if let Some(WitnessAttachment::Expr(on)) = on.filter(|_| self.wanted.contains(&0)) {
                                out.extend(file.expr_type_entered(*on, Some(self.index), entered, Reads::Whole).map(|t| (0, t)));
                            }
                            self.passes(file, &site_args(args).0, ahead, entered, out);
                            self.hands_on(file, args, ahead, w.span, out);
                        }
                        Counted::ByName(_, runs) if deep < SUBS_PER_QUESTION && args.iter().any(|a| reached(a.value(), w)) => self.taken_by(file, &runs, args, entered, deep, out),
                        Counted::ByName(..) | Counted::ByValue(..) | Counted::Constructs(_) | Counted::Uncounted(_) => {}
                    }
                }
            }
        }
    }

    /// What `args` of a call `file` writes are at the places `wanted`.
    fn passes(&self, file: &FileAnalysis, args: &[SiteArg], ahead: usize, entered: Option<&EnteredBy>, out: &mut PassedAt) {
        let read = |at, reads| file.expr_type_entered(at, Some(self.index), entered, reads);
        out.extend(passed_at(args, ahead, self.wanted, &Typing { value: &|at| read(at, Reads::Whole), kind: &|at| read(at, Reads::Kind).map(Top::of) }));
    }

    /// The caller's own `@_`, where `args` hand it on past `ahead` values.
    fn hands_on(&self, file: &FileAnalysis, args: &[CallArg], ahead: usize, at: Span, out: &mut PassedAt) {
        let ahead = ahead + args.iter().take_while(|a| !matches!(a, CallArg::Window { .. })).count();
        let Some(CallArg::Window { value: WitnessAttachment::Place(place), scope }) = args.iter().find(|a| matches!(a, CallArg::Window { .. })) else { return };
        let Some(sub) = file.scopes.get(scope.0 as usize).and_then(|s| s.owner) else { return };
        let from = file.target(file.symbol(sub));
        let passed = file.passed_to(&from, self.index, self.through, &|places| (0..places).collect());
        let order = file.type_order(Some(self.index));
        let entered = passed.enters(sub, stated_arguments(&file.witnesses, *scope), &order);
        let Some(list) = file.place_type_entered(place, ReadPoint::position(at.start), Some(self.index), entered.as_ref(), Reads::Whole) else { return };
        for &place in self.wanted.iter().filter(|p| **p >= ahead) {
            out.extend(list.slot((place - ahead) as u32, &order).map(|t| (place, t)));
        }
    }

    /// What a callee `contract` states passes the callback `target` is.
    fn by_contract(&self, file: &FileAnalysis, site: &Witness, contract: &Contract, out: &mut PassedAt) {
        if !self.wanted.first().is_some_and(|first| *first < contract.passes.len()) {
            return;
        }
        let holds = |t: &InferredType| self.holds(t);
        let passed = ReducerRegistry::with_defaults().passed_by_contract(&file.witnesses, &file.bag_context(Some(self.index)), site, contract, &holds);
        out.extend(passed.into_iter().enumerate().filter(|(place, _)| self.wanted.contains(place)).filter_map(|(place, t)| Some((place, t?))));
    }

    /// The calls of the method `target` runs with.
    fn beside(&self, file: &Whole, runs: &RunsWith, out: &mut PassedAt) {
        if !self.may_hold(file, &runs.value, None) {
            return;
        }
        let Some((file, sub)) = file.member_at(&runs.package, &runs.method, Some(self.index)).and_then(|at| self.body_at(file, &at)) else { return };
        self.called_as(&file, sub, runs.ahead as usize, out);
    }

    /// What the calls of `sub` pass, which `target` gets past `ahead` values.
    fn called_as(&self, file: &FileAnalysis, sub: SymbolId, ahead: usize, out: &mut PassedAt) {
        let wanted: BTreeSet<_> = self.wanted.iter().filter_map(|p| p.checked_sub(ahead)).collect();
        if wanted.is_empty() {
            return;
        }
        let passed = file.passed_to(&file.target(file.symbol(sub)), self.index, self.through, &|_| wanted.clone());
        out.extend(passed.0.into_iter().enumerate().flat_map(|(place, all)| all.into_iter().map(move |t| (place + ahead, t))));
    }

    /// The calls under the name `sub`, a method or a handler whose callable is
    /// the one written at `value`, was registered as.
    fn under_its_name(&self, file: &Whole, sub: SymbolId, value: &WitnessAttachment, out: &mut PassedAt) {
        let sym = file.symbol(sub);
        let SymbolDetail::Handler { owner, qualifier, params, .. } = &sym.detail else {
            // What runs in a method's place is stated beside it (`RunsWith`).
            if !sym.flags.contains(SymbolFlags::ANONYMOUS) {
                self.called_as(file, sub, 0, out);
            }
            return;
        };
        let handler = Handler {
            name: &sym.name,
            owner,
            class: self.owning_class(file, owner),
            qualifier: qualifier.as_ref().and_then(|q| file.handler_qualifier(q, Some(self.index))),
        };
        // The framework's own values come first, as many as it says it passes.
        let ahead = file.witnesses.all().iter().find_map(|w| match &w.payload {
            WitnessPayload::PassedIn(contract) if contract.value == *value => Some(contract.passes.len()),
            _ => None,
        });
        let ahead = ahead.unwrap_or_else(|| params.iter().take_while(|p| p.is_invocant()).count());
        self.dispatched(file, &handler, ahead, out);
        let own = file.origin().map(crate::util::canonical_path::CanonicalPath::resolve);
        self.index.with_callers(&sym.name, &mut |_, held, _| {
            let dispatches = |sites: &[CallSite]| sites.iter().any(|s| matches!(s.runs, CallRuns::Dispatched { .. }));
            for (held, _) in held.iter().filter(|(m, sites)| own.as_ref() != Some(&m.path) && dispatches(sites)).take(CALLS_PER_QUESTION) {
                self.dispatched(&self.index.bag_present(held), &handler, ahead, out);
            }
        });
    }

    /// The class whose object `owner` is the handler of, where one is.
    fn owning_class(&self, file: &FileAnalysis, owner: &HandlerOwner) -> Option<String> {
        let received = || Some(file.class_written_at(owner.receiver_at()?, self.index)?.class.into());
        owner.class().map(String::from).or_else(received)
    }

    /// What the dispatches of `handler` that `file` writes pass it. One on an
    /// object of a class above or below may be on the very object it was
    /// registered on.
    fn dispatched(&self, file: &FileAnalysis, handler: &Handler, ahead: usize, out: &mut PassedAt) {
        let order = self.home.bag_context(Some(self.index));
        for r in file.refs_named(handler.name).filter(|r| r.target_name == handler.name) {
            let (RefKind::DispatchCall { args: Some(region), .. }, Some(key)) = (&r.kind, r.handler_key()) else { continue };
            let related = match (&handler.class, self.owning_class(file, key.owner)) {
                (Some(on), Some(of)) => *on == of || order.ancestry(on).isa(&of) || order.ancestry(&of).isa(on),
                (None, None) => handler.owner == key.owner,
                (Some(_), None) | (None, Some(_)) => false,
            };
            if related && handler.qualifier.as_deref() == key.qualifier {
                self.passes(file, &file.handler_args(*region), ahead, None, out);
            }
        }
    }

    /// The body `at`, found from `file`, is in.
    fn body_at<'f>(&self, file: &Whole<'f>, at: &CalleeAt) -> Option<(Whole<'f>, SymbolId)> {
        match at {
            CalleeAt::Here(sub) => Some((file.clone(), *sub)),
            CalleeAt::There(at) => {
                let there = self.index.bag_present(&at.module);
                let sub = at.symbol(&there)?.id;
                Some((Whole::Held(there), sub))
            }
            CalleeAt::Installed { .. } | CalleeAt::Root(_) => None,
        }
    }

    /// The body the call `runs` names runs, on the first class its object may
    /// be of that has one.
    fn body_run<'f>(&self, file: &Whole<'f>, runs: &CallRuns, entered: Option<&EnteredBy>) -> Option<(Whole<'f>, SymbolId)> {
        let idx = Some(self.index as &dyn CrossFileLookup);
        let at = match runs {
            CallRuns::Here { package, name } => file.symbols.callables_in(name, Some(package)).next().map(|s| CalleeAt::Here(s.id)),
            CallRuns::Written { package, name } => file.packaged_callee(package, name, idx).at,
            CallRuns::Bare { package, name } => file.elsewhere_callee(name, ImportScope::in_package(package), None, idx).and_then(|c| c.at),
            CallRuns::From { class, name } => file.member_at(class, name, idx),
            CallRuns::Above { class, name } => parents_of(class, &file.packages, idx, &file.plugin.rails).iter().find_map(|parent| file.member_at(parent, name, idx)),
            CallRuns::On { on, name } => {
                let on = Top::of(file.expr_type_entered(*on, idx, entered, Reads::Kind)?);
                on.classes(&file.bag_context(idx)).anywhere().find_map(|class| file.member_at(class, name, idx))
            }
            CallRuns::Taken { .. } | CallRuns::Dispatched { .. } => None,
        };
        self.body_at(file, &at?)
    }

    /// Where a call `file` writes passes `target` to a sub, what that sub's
    /// body passes it.
    fn taken_by(&self, file: &Whole, runs: &CallRuns, args: &[CallArg], entered: Option<&EnteredBy>, deep: usize, out: &mut PassedAt) {
        let (written, _) = site_args(args);
        if !written.iter().any(|arg| self.passes_it(file, arg.at, entered)) {
            return;
        }
        let Some((theirs, sub)) = self.body_run(file, runs, entered) else { return };
        let read = |at, reads| file.expr_type_entered(at, Some(self.index), entered, reads);
        let ahead = usize::from(runs.passes_a_receiver());
        let every = (0..ahead + written.len()).collect();
        let mut values = vec![InferredType::Unknown; ahead + written.len()];
        for (place, t) in passed_at(&written, ahead, &every, &Typing { value: &|at| read(at, Reads::Whole), kind: &|at| read(at, Reads::Kind).map(Top::of) }) {
            values[place] = t;
        }
        if let CallRuns::On { on, .. } = runs {
            values[0] = read(*on, Reads::Whole).unwrap_or(InferredType::Unknown);
        }
        let entered = EnteredBy::new(sub, values);
        self.runs_in(&theirs, Some(&Body { span: theirs.symbol(sub).span, entered: &entered }), deep + 1, out);
    }
}

/// The arguments of the call `w` states.
fn written_args(w: &Witness) -> Option<&[CallArg]> {
    match &w.payload {
        WitnessPayload::Invoke { args, .. } => args.as_deref(),
        _ => None,
    }
}

impl FileAnalysis {
    /// The arguments a dispatch call writes for its handler.
    fn handler_args(&self, region: HandlerRegion) -> Vec<SiteArg> {
        match region {
            HandlerRegion::Elements(list) => {
                let entries = self.witnesses.for_attachment(&WitnessAttachment::Expr(list)).into_iter().find_map(|w| match &w.payload {
                    WitnessPayload::Composite(c) => match &**c {
                        Composite::Array(entries) => Some(entries),
                        _ => None,
                    },
                    _ => None,
                });
                let written = entries.into_iter().flatten().map_while(|e| match e {
                    ListEntry { value: WitnessAttachment::Expr(at), gives } => Some(SiteArg { at: *at, gives: *gives }),
                    _ => None,
                });
                written.collect()
            }
            HandlerRegion::After(name) => {
                let past = |w: &Witness| {
                    let (written, _) = site_args(written_args(w)?);
                    let nth = written.iter().position(|a| a.at == name)?;
                    Some(written[nth + 1..].to_vec())
                };
                self.witnesses.all().iter().filter(|w| contains_point(&w.span, name.start)).find_map(past).unwrap_or_default()
            }
        }
    }
}
