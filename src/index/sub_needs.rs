//! Which calls hand a sub an argument its body dies on
//! (`docs/adr/argument-needs.md`): each sub's needs with the ones it hands
//! its arguments on to followed, and each call's arguments held against them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use crate::index::module_index::ModuleIndex;
use crate::model::file_analysis::*;
use crate::model::witnesses::{CallArg, ListEntry, Callee as Called, Lookup, RefIdx, WitnessAttachment, WitnessPayload};
use crate::util::ghost_stats::count;

/// A body as some call runs it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Body {
    /// None for the file asked from as it stands in this pass, which may be a
    /// buffer the index does not hold.
    file: Option<Arc<PathBuf>>,
    row: u32,
    /// What it was found on, where it asks: it then calls a method of that
    /// object.
    on: Option<OnClass>,
}

/// What a body, or a sub it hands the argument on to, makes of its arguments.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Fact {
    Uses { slot: u16, by: ArgumentUse },
    /// It hands them on to a method of another of its arguments, so which sub
    /// takes them is for a call that passes that one to say.
    Waits(Waiting),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Waiting {
    /// The argument the method is called on.
    on: u16,
    name: Box<str>,
    args: Box<[(u16, u16)]>,
}

impl Fact {
    /// This fact of a callee as one of the body that hands it `args`.
    fn handed(&self, args: &[(u16, u16)]) -> Option<Fact> {
        let from = |to: u16| args.iter().find(|(_, at)| *at == to).map(|(slot, _)| *slot);
        Some(match self {
            Fact::Uses { slot, by } => Fact::Uses { slot: from(*slot)?, by: by.clone() },
            Fact::Waits(w) => {
                let args: Box<[_]> = w.args.iter().filter_map(|(slot, to)| Some((from(*slot)?, *to))).collect();
                (!args.is_empty()).then_some(Fact::Waits(Waiting { on: from(w.on)?, name: w.name.clone(), args }))?
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Solved {
    fact: Fact,
    /// The sub the arguments are handed on to for it, where it is not the
    /// body's own.
    handed_on: Option<Box<str>>,
}

/// The most calls waiting on an argument that one body keeps: subs that hand
/// their arguments round in another order make one for each order. Past it a
/// use is missed, never made up.
const MOST_WAITING: usize = 32;

type Rows = dashmap::DashMap<Body, Arc<[Solved]>>;

/// What the bodies of the index's files need, solved under one state of it
/// (`ModuleIndex::needs_memo`).
#[derive(Default)]
pub struct NeedsMemo {
    solved: Rows,
    names: std::sync::OnceLock<NamesInNeed>,
}

impl NeedsMemo {
    fn names(&self, idx: &ModuleIndex) -> &NamesInNeed {
        self.names.get_or_init(|| {
            let mut names = NamesInNeed::default();
            idx.for_each_cached_file(&mut |m| names.add(&m.analysis));
            names
        })
    }
}

/// The names of the bodies that need anything, so a call of any other name,
/// most of them, is never resolved.
#[derive(Default)]
struct NamesInNeed {
    any: HashSet<Box<str>>,
    /// Those that need something past the receiver, all a method call writes.
    past_receiver: HashSet<Box<str>>,
}

impl NamesInNeed {
    fn add(&mut self, fa: &FileAnalysis) {
        for row in &fa.sub_needs {
            let past = row.uses.iter().any(|(slot, _)| *slot > 0) || row.hands.iter().flat_map(|h| &h.args).any(|(slot, _)| *slot > 0);
            for name in &row.names {
                if !self.any.contains(name) {
                    self.any.insert(name.clone());
                }
                if past && !self.past_receiver.contains(name) {
                    self.past_receiver.insert(name.clone());
                }
            }
        }
    }

    /// Whether a member called `name`, or a constructor where none is named,
    /// may need something of its arguments.
    fn has_member(&self, name: Option<&str>) -> bool {
        name.map_or(!self.past_receiver.is_empty(), |name| self.past_receiver.contains(name))
    }

    fn has(&self, call: &Ref, name: &str) -> bool {
        match call.kind {
            RefKind::MethodCall { .. } => self.past_receiver.contains(name),
            _ => self.any.contains(name),
        }
    }
}

/// A call whose sub dies on what it is passed.
#[derive(Debug)]
pub struct BrokenNeed {
    /// The argument.
    pub at: Span,
    /// Its place among the ones the call writes, from 1.
    pub nth: usize,
    /// The sub as the call names it.
    pub called: String,
    /// What the argument is.
    pub is: Option<Shown>,
    /// The type it is declared to take, where that is what it breaks.
    pub takes: Option<Shown>,
    pub by: ArgumentUse,
    /// The sub the called one hands it on to for the use.
    pub handed_on: Option<Box<str>>,
}

/// The file asked from, or one the index holds.
#[derive(Clone)]
enum File<'a> {
    Asker(&'a FileAnalysis),
    Held(Arc<CachedModule>),
}

impl std::ops::Deref for File<'_> {
    type Target = FileAnalysis;
    fn deref(&self) -> &FileAnalysis {
        match self {
            File::Asker(f) => f,
            File::Held(m) => &m.analysis,
        }
    }
}

impl File<'_> {
    fn row(&self, body: &Body) -> &SubNeeds {
        &self.sub_needs[body.row as usize]
    }

    /// The one class the value written at `at` is of.
    fn class_at(&self, at: Span, idx: &ModuleIndex) -> Option<OnClass> {
        let top = match self {
            File::Asker(f) => f.expr_kind(at, Some(idx)).or_else(|| f.expr_top(at, Some(idx))),
            File::Held(m) => Top::written_in(m, at, idx),
        };
        top?.one_class(&self.bag_context(Some(idx)))
    }
}

/// Arguments handed on by one call of a body.
struct Edge {
    callee: Body,
    args: Box<[(u16, u16)]>,
    name: Box<str>,
}

/// One pass over one file's calls.
struct Pass<'a> {
    idx: &'a ModuleIndex,
    /// The asker's own view, which says whose `main` a plain call runs.
    scope: &'a ScopedLookup<'a>,
    memo: Arc<NeedsMemo>,
    /// The asker's own bodies, solved for this pass alone.
    own: Rows,
}

impl<'a> Pass<'a> {
    fn rows(&self, body: &Body) -> &Rows {
        if body.file.is_none() { &self.own } else { &self.memo.solved }
    }

    fn held(&self, body: &Body) -> Option<Arc<[Solved]>> {
        self.rows(body).get(body).map(|s| s.clone())
    }

    /// The body at `at`, found from `fa`, which is `from`, on an object of
    /// class `on`, and the file it is in; none for one that needs nothing, or
    /// that `scope`, the view of `fa`, may run without.
    fn body(&self, at: CalleeAt, on: Option<&OnClass>, from: &Option<Arc<PathBuf>>, fa: &File<'a>, scope: &ScopedLookup<'_>) -> Option<(Body, File<'a>)> {
        let (file, row, theirs) = match at {
            CalleeAt::Here(id) => (from.clone(), fa.needs_row(fa.body_of(fa.symbol(id)).span.start)?, fa.clone()),
            CalleeAt::There(at) => {
                let row = at.module.analysis.needs_row(at.decl_span.start)?;
                let package = at.package.as_deref().unwrap_or(crate::model::conventions::PERL_ROOT_PACKAGE);
                if !surely_declared(scope, fa.names(), fa.origin(), package, &at.name) {
                    return None;
                }
                (Some(Arc::new(at.module.path.to_path_buf())), row, File::Held(at.module))
            }
            CalleeAt::Installed { .. } | CalleeAt::Root(_) => return None,
        };
        let asks = theirs.sub_needs[row as usize].hands.iter().any(|h| matches!(h.on, HandedTo::OnArgument { slot: 0, .. }));
        Some((Body { file, row, on: on.filter(|_| asks).cloned() }, theirs))
    }

    /// The body that `name` runs on an object of `class` for sure.
    fn method(&self, class: &OnClass, name: &str, from: &Option<Arc<PathBuf>>, fa: &File<'a>, scope: &ScopedLookup<'_>) -> Option<(Body, File<'a>)> {
        let at = fa.method_run(class, name, scope)?;
        self.body(at, Some(class), from, fa, scope)
    }

    /// What `body` makes of its arguments itself, in source order, and the
    /// bodies it hands them on to.
    fn read(&self, body: &Body, fa: &File<'a>) -> (Vec<Fact>, Vec<(Edge, File<'a>)>) {
        let path = body.file.as_ref().map(|f| crate::util::canonical_path::CanonicalPath::resolve(f.as_path()));
        let theirs = std::cell::LazyCell::new(|| crate::index::resolve::origin_scope(self.idx, fa, path.as_ref()));
        let scope = || if body.file.is_none() { self.scope } else { &*theirs };
        let row = fa.row(body);
        let mut own: Vec<Fact> = row.uses.iter().map(|(slot, by)| Fact::Uses { slot: *slot, by: by.clone() }).collect();
        let mut out = Vec::new();
        for hand in &row.hands {
            let next = match &hand.on {
                HandedTo::Here(row) if fa.row_is_wrapped(&fa.sub_needs[*row as usize], scope()) => None,
                HandedTo::Here(row) => Some((Body { file: body.file.clone(), row: *row, on: None }, fa.clone())),
                HandedTo::OnArgument { slot, name } => match body.on.as_ref().filter(|_| *slot == 0) {
                    Some(class) => self.method(class, name, &body.file, fa, scope()),
                    None => {
                        own.push(Fact::Waits(Waiting { on: *slot, name: name.clone(), args: hand.args.clone() }));
                        None
                    }
                },
                HandedTo::OnValue { at, name } => {
                    count("needs.receivers_typed");
                    fa.class_at(*at, self.idx).and_then(|class| self.method(&class, name, &body.file, fa, scope()))
                }
                HandedTo::Method { class, name } => self.method(&OnClass { class: class.clone(), exact: true }, name, &body.file, fa, scope()),
                there @ HandedTo::Function { .. } => fa.handed_to(there, scope()).and_then(|at| self.body(at, None, &body.file, fa, scope())),
            };
            if let Some((callee, theirs)) = next {
                let name = theirs.row(&callee).names[0].clone();
                out.push((Edge { callee, args: hand.args.clone(), name }, theirs));
            }
        }
        (own, out)
    }

    /// What is made of `root`'s arguments on every run that comes back: the
    /// least answer of every body reachable from it, kept for each of them.
    fn solve(&self, root: Body, fa: File<'a>) -> Arc<[Solved]> {
        if let Some(s) = self.held(&root) {
            return s;
        }
        let mut edges: HashMap<Body, Vec<Edge>> = HashMap::new();
        let mut own: HashMap<Body, Vec<Fact>> = HashMap::new();
        let mut facts: HashMap<Body, HashSet<Fact>> = HashMap::new();
        let mut settled: HashSet<Body> = HashSet::new();
        // The calls that run each body: whose, and which of its edges.
        let mut handers: HashMap<Body, Vec<(Body, usize)>> = HashMap::new();
        let mut news: VecDeque<(Body, Fact)> = VecDeque::new();

        let mut todo = vec![(root.clone(), fa)];
        while let Some((body, fa)) = todo.pop() {
            if edges.contains_key(&body) || settled.contains(&body) {
                continue;
            }
            if let Some(known) = self.held(&body) {
                news.extend(known.iter().map(|s| (body.clone(), s.fact.clone())));
                settled.insert(body);
                continue;
            }
            count("needs.bodies_solved");
            let (made, hands) = self.read(&body, &fa);
            news.extend(made.iter().map(|fact| (body.clone(), fact.clone())));
            own.insert(body.clone(), made);
            let mut out = Vec::new();
            for (edge, theirs) in hands {
                handers.entry(edge.callee.clone()).or_default().push((body.clone(), out.len()));
                todo.push((edge.callee.clone(), theirs));
                out.push(edge);
            }
            edges.insert(body, out);
        }
        while let Some((body, fact)) = news.pop_front() {
            let known = facts.entry(body.clone()).or_default();
            let full = || known.iter().filter(|f| matches!(f, Fact::Waits(_))).count() >= MOST_WAITING;
            if known.contains(&fact) || matches!(fact, Fact::Waits(_)) && full() {
                continue;
            }
            for (hander, nth) in handers.get(&body).into_iter().flatten() {
                if let Some(theirs) = fact.handed(&edges[hander][*nth].args) {
                    news.push_back((hander.clone(), theirs));
                }
            }
            known.insert(fact);
        }
        // Said of the first edge that leads to the use, so it reads the same
        // whichever body was asked first.
        let sorted: HashMap<&Body, Vec<&Fact>> = facts
            .iter()
            .map(|(body, of)| {
                let mut of: Vec<&Fact> = of.iter().collect();
                of.sort_unstable();
                (body, of)
            })
            .collect();
        for (body, edges) in &edges {
            let mut seen: HashSet<Fact> = HashSet::new();
            let mut solved: Vec<Solved> = Vec::new();
            for fact in &own[body] {
                if seen.insert(fact.clone()) {
                    solved.push(Solved { fact: fact.clone(), handed_on: None });
                }
            }
            for edge in edges {
                for fact in sorted.get(&edge.callee).into_iter().flatten().filter_map(|f| f.handed(&edge.args)) {
                    if seen.insert(fact.clone()) {
                        solved.push(Solved { fact, handed_on: Some(edge.name.clone()) });
                    }
                }
            }
            self.rows(body).insert(body.clone(), solved.into());
        }
        self.held(&root).expect("the root is among the bodies solved")
    }

    /// The uses one call's arguments meet: `solved`, with each method that
    /// waits on an argument followed to the class `class_of` says the call
    /// passes there.
    fn met(&self, solved: &[Solved], fa: &File<'a>, class_of: impl Fn(u16) -> Option<OnClass>) -> Vec<(u16, ArgumentUse, Option<Box<str>>)> {
        let mut out = Vec::new();
        let mut seen: HashSet<Waiting> = HashSet::new();
        let mut todo: VecDeque<Solved> = solved.iter().cloned().collect();
        while let Some(Solved { fact, handed_on }) = todo.pop_front() {
            let waiting = match fact {
                Fact::Uses { slot, by } => {
                    out.push((slot, by, handed_on));
                    continue;
                }
                Fact::Waits(w) => w,
            };
            if seen.len() >= MOST_WAITING || !seen.insert(waiting.clone()) {
                continue;
            }
            let Some(class) = class_of(waiting.on) else { continue };
            let Some((body, theirs)) = self.method(&class, &waiting.name, &None, fa, self.scope) else { continue };
            for s in self.solve(body, theirs).iter() {
                if let Some(fact) = s.fact.handed(&waiting.args) {
                    todo.push_back(Solved { fact, handed_on: handed_on.clone().or_else(|| Some(waiting.name.clone())) });
                }
            }
        }
        out
    }
}

/// A call one `Invoke` makes, and the body it runs.
struct Call {
    span: Span,
    /// The sub as the call names it.
    name: String,
    /// The arguments the call writes before its first: the receiver.
    receiver: usize,
}

/// The ref of the call whose `Invoke` sits on `at`.
fn call_of<'f>(fa: &'f FileAnalysis, at: &WitnessAttachment, callee: &Called) -> Option<&'f Ref> {
    match (at, callee) {
        (WitnessAttachment::Expression(RefIdx(i)), _) => fa.refs().get(*i as usize),
        // A plain call names its sub ahead of its arguments, which may name
        // subs too; what calls no sub by name (`new Foo(\&start)`) has only
        // those.
        (WitnessAttachment::Expr(s), Called::Function { name, .. } | Called::Bare { name, .. } | Called::Package { name, .. }) => fa
            .refs()
            .inside(*s)
            .find(|r| matches!(r.kind, RefKind::FunctionCall))
            .filter(|r| r.unqualified_target_name(fa.names()) == split_qualified(name, fa.names()).1),
        _ => None,
    }
}

/// One call of a sub that needs something of what it passes.
struct Held<'c> {
    call: Call,
    args: &'c [CallArg],
    needs: Vec<(u16, ArgumentUse, Option<Box<str>>)>,
}

/// Where the argument that fills the callee's place `slot` is written, in a
/// call that writes `receiver` values before its arguments. Past one that may
/// give more values than one, or none, no place is known.
fn written(fa: &FileAnalysis, idx: &ModuleIndex, args: &[CallArg], receiver: usize, slot: u16) -> Option<Span> {
    let nth = usize::from(slot).checked_sub(receiver)?;
    let mut at = None;
    for arg in args.get(..=nth)? {
        at = Some(match arg {
            CallArg::One(WitnessAttachment::Expr(at)) => *at,
            CallArg::MayGiveList(ListEntry { value: WitnessAttachment::Expr(at), gives }) => {
                fa.expr_top(*at, Some(idx))?.fills_one_place(*gives).then_some(*at)?
            }
            _ => return None,
        });
    }
    at
}

/// The calls `fa` makes that a sub's needs bear on.
fn held_calls<'f>(fa: &'f FileAnalysis, idx: &ModuleIndex, scope: &ScopedLookup<'_>) -> Vec<Held<'f>> {
    let pass = Pass { idx, scope, memo: idx.needs_memo(), own: Rows::default() };
    let mut own_names = NamesInNeed::default();
    own_names.add(fa);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut names_run = NamesRun::default();
    for w in fa.witnesses.all() {
        let WitnessPayload::Invoke { args: Some(args), callee, receiver, .. } = &w.payload else { continue };
        if args.is_empty() {
            continue;
        }
        let asker = File::Asker(fa);
        let (call, runs) = if let (WitnessAttachment::Expr(span), Called::Method { lookup, .. } | Called::Construct { lookup }) = (&w.attachment, callee) {
            // The call itself says what it is made on and which member it runs.
            let named = match callee {
                Called::Method { name, .. } => Some(name.as_str()),
                _ => None,
            };
            if !own_names.has_member(named) && !pass.memo.names(idx).has_member(named) || !seen.insert(*span) {
                continue;
            }
            count("needs.calls_resolved");
            let on = match (lookup, receiver) {
                (Lookup::Named(class), _) => Some(OnClass { class: class.as_str().into(), exact: true }),
                (Lookup::Receiver, Some(WitnessAttachment::Expr(on))) => fa.class_written_at(*on, idx),
                _ => None,
            };
            let Some(on) = on else { continue };
            let Some(at) = fa.member_run(&on, named, idx) else { continue };
            (Call { span: *span, name: named.unwrap_or(&on.class).to_string(), receiver: 1 }, (at, Some(on)))
        } else {
            let Some(call) = call_of(fa, &w.attachment, callee) else { continue };
            if !matches!(call.kind, RefKind::FunctionCall | RefKind::MethodCall { .. }) || call.runs_builtin() || !seen.insert(call.span) {
                continue;
            }
            let name = call.unqualified_target_name(fa.names());
            if !own_names.has(call, name) && !pass.memo.names(idx).has(call, name) {
                continue;
            }
            count("needs.calls_resolved");
            let Some(runs) = fa.body_run(call, idx, scope, &mut names_run) else { continue };
            let receiver = usize::from(matches!(call.kind, RefKind::MethodCall { .. }));
            (Call { span: call.span, name: call.target_name.clone(), receiver }, runs)
        };
        let (at, class) = runs;
        let receiver = call.receiver;
        let Some((body, theirs)) = pass.body(at, class.as_ref(), &None, &asker, scope) else { continue };
        let solved = pass.solve(body, theirs);
        let class_of = |slot: u16| {
            if usize::from(slot) < receiver {
                return class.clone();
            }
            asker.class_at(written(fa, idx, args, receiver, slot)?, idx)
        };
        let needs = pass.met(&solved, &asker, class_of);
        if !needs.is_empty() {
            out.push(Held { call, args, needs });
        }
    }
    out.sort_by_key(|held| held.call.span.start);
    out
}

/// What `fa`'s calls are held to, as one number: another file's save bears on
/// `argument-breaks-sub` here only where it moves.
pub fn needs_read(fa: &FileAnalysis, idx: &ModuleIndex, scope: &ScopedLookup<'_>) -> u64 {
    digest(&held_calls(fa, idx, scope))
}

fn digest(calls: &[Held<'_>]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for held in calls {
        (held.call.span, &held.needs).hash(&mut h);
    }
    h.finish()
}

/// The arguments of `fa`'s calls the sub called dies on, one per argument, and
/// what the calls were held to (`needs_read`). `scope` is the file's own view;
/// types are asked under `idx`, whose answers the caller's pass keeps.
pub fn broken_needs(fa: &FileAnalysis, idx: &ModuleIndex, scope: &ScopedLookup<'_>) -> (Vec<BrokenNeed>, u64) {
    let calls = held_calls(fa, idx, scope);
    let order = fa.bag_context(Some(idx));
    let apart = |a: &str, b: &str| fa.classes_apart(a, b, Some(idx));
    let mut out = Vec::new();
    for Held { call, args, needs } in &calls {
        for nth in 0..args.len() {
            let slot = (nth + call.receiver) as u16;
            let asked: Vec<_> = needs.iter().filter(|(at, ..)| *at == slot).collect();
            if asked.is_empty() {
                continue;
            }
            let Some(at) = written(fa, idx, args, call.receiver, slot) else { break };
            count("needs.arguments_typed");
            let top = std::cell::LazyCell::new(|| fa.expr_kind(at, Some(idx)).or_else(|| fa.expr_top(at, Some(idx))));
            let dies = |by: &ArgumentUse| match by {
                ArgumentUse::Method(name) => fa.method_dies_on(at, name, Some(idx)),
                ArgumentUse::Reference(needs) => top.as_ref().is_some_and(|t| t.dies_used(ValueUse::Reference(*needs), &order, &apart)),
                ArgumentUse::Declared(bound) => top.as_ref().is_some_and(|t| t.dies_used(ValueUse::Declared(bound), &order, &apart)),
            };
            if let Some((_, by, handed_on)) = asked.into_iter().find(|(_, by, _)| dies(by)) {
                out.push(BrokenNeed {
                    at,
                    nth: nth + 1,
                    called: call.name.clone(),
                    is: fa.expr_type_whole(at, Some(idx)).and_then(|t| fa.shown(t, Some(idx))),
                    takes: fa.shown_need(by, Some(idx)),
                    by: by.clone(),
                    handed_on: handed_on.clone(),
                });
            }
        }
    }
    let read = digest(&calls);
    (out, read)
}
