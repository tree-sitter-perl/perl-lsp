//! Which calls hand a sub an argument its body dies on
//! (`docs/adr/argument-needs.md`): each sub's needs with the ones it hands
//! its arguments on to followed, and each call's arguments held against them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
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

/// The file a fact is only true with, which a run may do without or have
/// another in the place of; none for one that holds in every run.
type OnlyIn = Option<Arc<Path>>;

/// A sub some call may run.
struct Runs<'a> {
    body: Body,
    fa: File<'a>,
    only_in: OnlyIn,
}

/// What one call may run.
struct MayRunBodies<'a> {
    bodies: Vec<Runs<'a>>,
    /// Whether it is sure to run one of `bodies`.
    sure: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Solved {
    fact: Fact,
    only_in: OnlyIn,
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
    /// What the argument is, or where it only `may` be, those of its values.
    pub is: Option<Shown>,
    /// Other values of it go on, so it breaks the sub on some runs only.
    pub may: bool,
    /// The type it is declared to take, where that is what it breaks.
    pub takes: Option<Shown>,
    pub by: ArgumentUse,
    /// The sub the called one hands it on to for the use.
    pub handed_on: Option<Box<str>>,
    /// The files it dies in, where a run may have none of them: no proof.
    pub only_in: Vec<Arc<Path>>,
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
    only_in: OnlyIn,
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

    /// The bodies a call of `at` may run, found from `fa`, which is `from`, on
    /// an object of class `on`: those that need anything.
    fn bodies(&self, at: CalleeAt, on: Option<&OnClass>, from: &Option<Arc<PathBuf>>, fa: &File<'a>, scope: &ScopedLookup<'_>) -> MayRunBodies<'a> {
        let body = |file: Option<Arc<PathBuf>>, row: u32, theirs: &File<'a>| {
            let asks = theirs.sub_needs[row as usize].hands.iter().any(|h| matches!(h.on, HandedTo::OnArgument { slot: 0, .. }));
            Body { file, row, on: on.filter(|_| asks).cloned() }
        };
        let (at, asker) = match at {
            CalleeAt::Here(id) => {
                let row = fa.needs_row(fa.body_of(fa.symbol(id)).span.start);
                let bodies = row.map(|row| Runs { body: body(from.clone(), row, fa), fa: fa.clone(), only_in: None });
                return MayRunBodies { bodies: bodies.into_iter().collect(), sure: true };
            }
            CalleeAt::There(at) if at.module.analysis.needs_row(at.decl_span.start).is_some() || !at.module.loads_as(at.package.as_deref().unwrap_or_default()) => (at, fa.origin()),
            _ => return MayRunBodies { bodies: Vec::new(), sure: false },
        };
        let runs = at.may_run(scope, fa.names(), asker);
        let several = runs.all.len() > 1;
        let mut bodies = Vec::new();
        for at in &runs.all {
            if let Some(row) = at.module.analysis.needs_row(at.decl_span.start) {
                let theirs = File::Held(Arc::clone(&at.module));
                let only_in = (several || !runs.sure).then(|| Arc::from(at.module.path.as_path()));
                bodies.push(Runs { body: body(Some(Arc::new(at.module.path.to_path_buf())), row, &theirs), fa: theirs, only_in });
            }
        }
        let sure = runs.sure && bodies.len() == runs.all.len();
        MayRunBodies { bodies, sure }
    }

    /// The bodies that `name` may run on an object of `class`.
    fn method(&self, class: &OnClass, name: &str, from: &Option<Arc<PathBuf>>, fa: &File<'a>, scope: &ScopedLookup<'_>) -> Option<MayRunBodies<'a>> {
        let at = fa.method_run(class, name, scope)?;
        Some(self.bodies(at, Some(class), from, fa, scope))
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
                HandedTo::Here(row) => {
                    let body = Body { file: body.file.clone(), row: *row, on: None };
                    Some(MayRunBodies { bodies: vec![Runs { body, fa: fa.clone(), only_in: None }], sure: true })
                }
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
                there @ HandedTo::Function { .. } => fa.handed_to(there, scope()).map(|at| self.bodies(at, None, &body.file, fa, scope())),
            };
            for Runs { body: callee, fa: theirs, only_in } in next.into_iter().flat_map(|next| next.bodies) {
                let name = theirs.row(&callee).names[0].clone();
                out.push((Edge { callee, args: hand.args.clone(), name, only_in }, theirs));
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
        // One that holds in every run hides the same with a file it needs.
        let mut facts: HashMap<Body, HashSet<(Fact, OnlyIn)>> = HashMap::new();
        let mut settled: HashSet<Body> = HashSet::new();
        // The calls that run each body: whose, and which of its edges.
        let mut handers: HashMap<Body, Vec<(Body, usize)>> = HashMap::new();
        let mut news: VecDeque<(Body, Fact, OnlyIn)> = VecDeque::new();

        let mut todo = vec![(root.clone(), fa)];
        while let Some((body, fa)) = todo.pop() {
            if edges.contains_key(&body) || settled.contains(&body) {
                continue;
            }
            if let Some(known) = self.held(&body) {
                news.extend(known.iter().map(|s| (body.clone(), s.fact.clone(), s.only_in.clone())));
                settled.insert(body);
                continue;
            }
            count("needs.bodies_solved");
            let (made, hands) = self.read(&body, &fa);
            news.extend(made.iter().map(|fact| (body.clone(), fact.clone(), None)));
            own.insert(body.clone(), made);
            let mut out = Vec::new();
            for (edge, theirs) in hands {
                handers.entry(edge.callee.clone()).or_default().push((body.clone(), out.len()));
                todo.push((edge.callee.clone(), theirs));
                out.push(edge);
            }
            edges.insert(body, out);
        }
        while let Some((body, fact, only_in)) = news.pop_front() {
            let known = facts.entry(body.clone()).or_default();
            let full = || known.iter().filter(|(f, _)| matches!(f, Fact::Waits(_))).count() >= MOST_WAITING;
            let fact = (fact, only_in);
            if known.contains(&fact) || known.contains(&(fact.0.clone(), None)) || matches!(fact.0, Fact::Waits(_)) && full() {
                continue;
            }
            for (hander, nth) in handers.get(&body).into_iter().flatten() {
                let edge = &edges[hander][*nth];
                if let Some(theirs) = fact.0.handed(&edge.args) {
                    news.push_back((hander.clone(), theirs, fact.1.clone().or_else(|| edge.only_in.clone())));
                }
            }
            known.insert(fact);
        }
        // Said of the first edge that leads to the use, so it reads the same
        // whichever body was asked first.
        let sorted: HashMap<&Body, Vec<&(Fact, OnlyIn)>> = facts
            .iter()
            .map(|(body, of)| {
                let mut of: Vec<&(Fact, OnlyIn)> = of.iter().collect();
                of.sort_unstable();
                (body, of)
            })
            .collect();
        for (body, edges) in &edges {
            let mut seen: HashSet<Fact> = HashSet::new();
            let mut solved: Vec<Solved> = Vec::new();
            for fact in &own[body] {
                if seen.insert(fact.clone()) {
                    solved.push(Solved { fact: fact.clone(), only_in: None, handed_on: None });
                }
            }
            // What holds in every run is said before what may not.
            for certain in [true, false] {
                for edge in edges {
                    for (fact, only_in) in sorted.get(&edge.callee).into_iter().flatten() {
                        let only_in = only_in.as_ref().or(edge.only_in.as_ref());
                        let Some(fact) = fact.handed(&edge.args).filter(|_| only_in.is_none() == certain) else { continue };
                        if seen.insert(fact.clone()) {
                            solved.push(Solved { fact, only_in: only_in.cloned(), handed_on: Some(edge.name.clone()) });
                        }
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
    fn met(&self, solved: &[Solved], fa: &File<'a>, class_of: impl Fn(u16) -> Option<OnClass>) -> Vec<Need> {
        let mut out = Vec::new();
        let mut seen: HashSet<Waiting> = HashSet::new();
        let mut todo: VecDeque<Solved> = solved.iter().cloned().collect();
        while let Some(Solved { fact, only_in, handed_on }) = todo.pop_front() {
            let waiting = match fact {
                Fact::Uses { slot, by } => {
                    out.push(Need { slot, by, handed_on, only_in });
                    continue;
                }
                Fact::Waits(w) => w,
            };
            if seen.len() >= MOST_WAITING || !seen.insert(waiting.clone()) {
                continue;
            }
            let Some(class) = class_of(waiting.on) else { continue };
            let Some(runs) = self.method(&class, &waiting.name, &None, fa, self.scope) else { continue };
            for run in runs.bodies {
                for s in self.solve(run.body, run.fa).iter() {
                    if let Some(fact) = s.fact.handed(&waiting.args) {
                        let only_in = only_in.clone().or_else(|| s.only_in.clone()).or_else(|| run.only_in.clone());
                        todo.push_back(Solved { fact, only_in, handed_on: handed_on.clone().or_else(|| Some(waiting.name.clone())) });
                    }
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

/// A use the sub a call runs makes of one of its arguments.
#[derive(Hash)]
struct Need {
    slot: u16,
    by: ArgumentUse,
    handed_on: Option<Box<str>>,
    only_in: OnlyIn,
}

/// One call of a sub that needs something of what it passes.
struct Held<'c> {
    call: Call,
    args: &'c [CallArg],
    /// What each body it may run needs, and the file of one it may not run.
    bodies: Vec<(OnlyIn, Vec<Need>)>,
    /// Whether it is sure to run one of them.
    sure: bool,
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
        let Some((counted, args)) = fa.counted(w) else { continue };
        if args.is_empty() {
            continue;
        }
        let named = match &counted {
            Counted::ByName(name, _) => Some(*name),
            Counted::Constructs(_) | Counted::Uncounted(Uncounted::UnwrittenReceiver | Uncounted::NoPackage) => None,
            // TODO(needs-through-values): what the value holds may be one sub
            // of several, each with needs of its own.
            Counted::ByValue(..) => continue,
            Counted::Uncounted(Uncounted::PluginsCode | Uncounted::Stands | Uncounted::Overload) => continue,
        };
        let WitnessPayload::Invoke { callee, receiver, .. } = &w.payload else { continue };
        let asker = File::Asker(fa);
        let (call, runs) = if let (WitnessAttachment::Expr(span), Called::Method { lookup, .. } | Called::Construct { lookup }) = (&w.attachment, callee) {
            // The call itself says what it is made on and which member it runs.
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
        let class_of = |slot: u16| {
            if usize::from(slot) < receiver {
                return class.clone();
            }
            asker.class_at(written(fa, idx, args, receiver, slot)?, idx)
        };
        let runs = pass.bodies(at, class.as_ref(), &None, &asker, scope);
        let needs = |run: Runs<'_>| (run.only_in, pass.met(&pass.solve(run.body, run.fa), &asker, class_of));
        let bodies: Vec<_> = runs.bodies.into_iter().map(needs).collect();
        if bodies.iter().any(|(_, needs)| !needs.is_empty()) {
            out.push(Held { call, args, bodies, sure: runs.sure });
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
        (held.call.span, &held.bodies, held.sure).hash(&mut h);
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
    for Held { call, args, bodies, sure } in &calls {
        for nth in 0..args.len() {
            let slot = (nth + call.receiver) as u16;
            if !bodies.iter().flat_map(|(_, needs)| needs).any(|n| n.slot == slot) {
                continue;
            }
            let Some(at) = written(fa, idx, args, call.receiver, slot) else { break };
            count("needs.arguments_typed");
            let top = std::cell::LazyCell::new(|| fa.expr_kind(at, Some(idx)).or_else(|| fa.expr_top(at, Some(idx))));
            let used = |by: &ArgumentUse| match by {
                ArgumentUse::Method(name) => fa.method_called_on(at, name, Some(idx)),
                ArgumentUse::Reference(needs) => top.as_ref().map_or(UseVerdict::Takes, |t| t.used_as(ValueUse::Reference(*needs), &order, &apart)),
                ArgumentUse::Declared(bound) => top.as_ref().map_or(UseVerdict::Takes, |t| t.used_as(ValueUse::Declared(bound), &order, &apart)),
            };
            let whole = std::cell::LazyCell::new(|| fa.expr_type_whole(at, Some(idx)));
            // The use each body dies on, one that holds in every run first;
            // and the first it may die on.
            let may = std::cell::OnceCell::new();
            let first = |needs: &'_ Vec<Need>| {
                let among = |sure: bool| {
                    needs.iter().position(|n| {
                        n.slot == slot
                            && n.only_in.is_none() == sure
                            && match used(&n.by) {
                                UseVerdict::Dies(_) => true,
                                UseVerdict::MayDie(arms) => {
                                    let _ = may.set((n.by.clone(), n.handed_on.clone(), arms));
                                    false
                                }
                                UseVerdict::Takes | UseVerdict::NeverRuns => false,
                            }
                    })
                };
                among(true).or_else(|| among(false))
            };
            let died: Vec<(&OnlyIn, &Need)> = bodies.iter().filter_map(|(file, needs)| Some((file, &needs[first(needs)?]))).collect();
            let Some((_, need)) = died.first() else {
                let Some((by, handed_on, mut arms)) = may.into_inner() else { continue };
                // A kind says less than the value: what a list holds, which
                // the hint shows.
                if let (ArgumentUse::Reference(needs), Some(value)) = (&by, whole.as_ref()) {
                    match value.where_it_dies(UsedAs::Reference(*needs)) {
                        UseVerdict::Dies(now) | UseVerdict::MayDie(now) => arms = now,
                        UseVerdict::Takes | UseVerdict::NeverRuns => continue,
                    }
                }
                out.push(BrokenNeed {
                    at,
                    nth: nth + 1,
                    called: call.name.clone(),
                    is: join_all(&arms, &order).and_then(|t| fa.shown(t, Some(idx))),
                    may: true,
                    takes: None,
                    by,
                    handed_on,
                    only_in: Vec::new(),
                });
                continue;
            };
            let proved = *sure && died.len() == bodies.len() && died.iter().all(|(_, n)| n.only_in.is_none());
            let mut only_in: Vec<Arc<Path>> = Vec::new();
            for file in died.iter().filter(|_| !proved).filter_map(|(file, n)| n.only_in.as_ref().or(file.as_ref())) {
                if !only_in.contains(file) {
                    only_in.push(Arc::clone(file));
                }
            }
            out.push(BrokenNeed {
                at,
                nth: nth + 1,
                called: call.name.clone(),
                is: whole.clone().and_then(|t| fa.shown(t, Some(idx))),
                may: false,
                takes: fa.shown_need(&need.by, Some(idx)),
                by: need.by.clone(),
                handed_on: need.handed_on.clone(),
                only_in,
            });
        }
    }
    let read = digest(&calls);
    (out, read)
}
