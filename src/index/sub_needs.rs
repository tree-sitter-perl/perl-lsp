//! Which calls hand a sub an argument its body dies on
//! (`docs/adr/argument-needs.md`): each sub's needs with the ones it hands
//! its arguments on to followed, and each call's arguments held against them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use crate::index::module_index::ModuleIndex;
use crate::model::file_analysis::*;
use crate::model::witnesses::{CallArg, Callee as Called, RefIdx, WitnessAttachment, WitnessPayload};
use crate::util::ghost_stats::count;

/// A body: a row of a file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Body {
    /// None for the file asked from as it stands in this pass, which may be a
    /// buffer the index does not hold.
    file: Option<Arc<PathBuf>>,
    row: u32,
}

/// One use a body or what it hands the argument on to makes of an argument.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Solved {
    slot: u16,
    by: ArgumentUse,
    /// The sub the argument is handed on to for it, where the body itself does
    /// not make the use.
    handed_on: Option<Box<str>>,
}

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
            let past = row.needs.iter().any(|n| n.slot > 0);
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
    pub by: ArgumentUse,
    /// The sub the called one hands it on to for the use.
    pub handed_on: Option<Box<str>>,
}

/// The file asked from, or one the index holds.
#[derive(Clone)]
enum File<'a> {
    Asker(&'a FileAnalysis),
    Held(Arc<FileAnalysis>),
}

impl std::ops::Deref for File<'_> {
    type Target = FileAnalysis;
    fn deref(&self) -> &FileAnalysis {
        match self {
            File::Asker(f) => f,
            File::Held(f) => f,
        }
    }
}

impl File<'_> {
    fn row(&self, body: &Body) -> &SubNeeds {
        &self.sub_needs[body.row as usize]
    }
}

/// An argument handed on: the `slot` of one body as the `to` of another.
struct Edge {
    slot: u16,
    callee: Body,
    to: u16,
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

    /// The body at `at`, found from `fa`, which is `from`, and the file it is
    /// in; none for one that needs nothing.
    fn body(&self, at: CalleeAt, from: &Option<Arc<PathBuf>>, fa: &File<'a>) -> Option<(Body, File<'a>)> {
        match at {
            CalleeAt::Here(id) => {
                let row = fa.needs_row(fa.body_of(fa.symbol(id)).span.start)?;
                Some((Body { file: from.clone(), row }, fa.clone()))
            }
            CalleeAt::There(at) => {
                let row = at.module.analysis.needs_row(at.decl_span.start)?;
                let file = Some(Arc::new(at.module.path.to_path_buf()));
                Some((Body { file, row }, File::Held(at.module.analysis.clone())))
            }
            CalleeAt::Installed { .. } => None,
        }
    }

    /// The bodies `body` hands its arguments on to.
    fn edges(&self, body: &Body, fa: &File<'a>) -> Vec<(Edge, File<'a>)> {
        let path = body.file.as_ref().map(|f| crate::util::canonical_path::CanonicalPath::resolve(f.as_path()));
        let theirs = std::cell::LazyCell::new(|| crate::index::resolve::origin_scope(self.idx, fa, path.as_ref()));
        let scope = || if body.file.is_none() { self.scope } else { &*theirs };
        let mut out = Vec::new();
        for need in &fa.row(body).needs {
            let NeedKind::HandedOn { on, to } = &need.kind else { continue };
            let next = match on {
                HandedTo::Here(row) if fa.row_is_wrapped(&fa.sub_needs[*row as usize], scope()) => None,
                HandedTo::Here(row) => Some((Body { row: *row, ..body.clone() }, fa.clone())),
                there => fa.handed_to(there, scope()).and_then(|at| self.body(at, &body.file, fa)),
            };
            if let Some((callee, theirs)) = next {
                let name = theirs.row(&callee).names[0].clone();
                out.push((Edge { slot: need.slot, callee, to: *to, name }, theirs));
            }
        }
        out
    }

    /// The uses made of `root`'s arguments on every run that comes back: the
    /// least answer of every body reachable from it, kept for each of them.
    fn solve(&self, root: Body, fa: File<'a>) -> Arc<[Solved]> {
        if let Some(s) = self.held(&root) {
            return s;
        }
        let mut edges: HashMap<Body, Vec<Edge>> = HashMap::new();
        // A body's own uses in source order, and every use found so far.
        let mut own: HashMap<Body, Vec<(u16, ArgumentUse)>> = HashMap::new();
        let mut uses: HashSet<(Body, u16, ArgumentUse)> = HashSet::new();
        let mut settled: HashSet<Body> = HashSet::new();
        let mut handers: HashMap<(Body, u16), Vec<(Body, u16)>> = HashMap::new();
        let mut news: VecDeque<(Body, u16, ArgumentUse)> = VecDeque::new();

        let mut todo = vec![(root.clone(), fa)];
        while let Some((body, fa)) = todo.pop() {
            if edges.contains_key(&body) || settled.contains(&body) {
                continue;
            }
            if let Some(known) = self.held(&body) {
                news.extend(known.iter().map(|s| (body.clone(), s.slot, s.by.clone())));
                settled.insert(body);
                continue;
            }
            count("needs.bodies_solved");
            let made: Vec<_> = fa
                .row(&body)
                .needs
                .iter()
                .filter_map(|n| match &n.kind {
                    NeedKind::Used(by) => Some((n.slot, by.clone())),
                    NeedKind::HandedOn { .. } => None,
                })
                .collect();
            news.extend(made.iter().map(|(slot, by)| (body.clone(), *slot, by.clone())));
            own.insert(body.clone(), made);
            let mut out = Vec::new();
            for (edge, theirs) in self.edges(&body, &fa) {
                handers.entry((edge.callee.clone(), edge.to)).or_default().push((body.clone(), edge.slot));
                todo.push((edge.callee.clone(), theirs));
                out.push(edge);
            }
            edges.insert(body, out);
        }
        while let Some(found) = news.pop_front() {
            if !uses.insert(found.clone()) {
                continue;
            }
            let (body, slot, by) = found;
            for (hander, theirs) in handers.get(&(body, slot)).into_iter().flatten() {
                news.push_back((hander.clone(), *theirs, by.clone()));
            }
        }
        // Said of the first edge that leads to the use, so it reads the same
        // whichever body was asked first.
        let mut kinds: HashMap<(&Body, u16), Vec<&ArgumentUse>> = HashMap::new();
        for (body, slot, by) in &uses {
            kinds.entry((body, *slot)).or_default().push(by);
        }
        for of in kinds.values_mut() {
            of.sort_unstable();
        }
        for (body, edges) in &edges {
            let mut seen: HashSet<(u16, &ArgumentUse)> = HashSet::new();
            let mut solved: Vec<Solved> = Vec::new();
            for (slot, by) in &own[body] {
                if seen.insert((*slot, by)) {
                    solved.push(Solved { slot: *slot, by: by.clone(), handed_on: None });
                }
            }
            for edge in edges {
                for by in kinds.get(&(&edge.callee, edge.to)).into_iter().flatten() {
                    if seen.insert((edge.slot, by)) {
                        solved.push(Solved { slot: edge.slot, by: (*by).clone(), handed_on: Some(edge.name.clone()) });
                    }
                }
            }
            self.rows(body).insert(body.clone(), solved.into());
        }
        self.held(&root).expect("the root is among the bodies solved")
    }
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

/// The arguments of `fa`'s calls the sub called dies on, one per argument.
/// `scope` is the file's own view; types are asked under `idx`, whose answers
/// the caller's pass keeps.
pub fn broken_needs(fa: &FileAnalysis, idx: &ModuleIndex, scope: &ScopedLookup<'_>) -> Vec<BrokenNeed> {
    let pass = Pass { idx, scope, memo: idx.needs_memo(), own: Rows::default() };
    let mut own_names = NamesInNeed::default();
    own_names.add(fa);
    let order = fa.type_order(Some(idx));
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for w in fa.witnesses.all() {
        let WitnessPayload::Invoke { args: Some(args), callee, .. } = &w.payload else { continue };
        if args.is_empty() {
            continue;
        }
        let Some(call) = call_of(fa, &w.attachment, callee) else { continue };
        if !matches!(call.kind, RefKind::FunctionCall | RefKind::MethodCall { .. }) || call.runs_builtin() || !seen.insert(call.span) {
            continue;
        }
        let name = call.unqualified_target_name(fa.names());
        if !own_names.has(call, name) && !pass.memo.names(idx).has(call, name) {
            continue;
        }
        count("needs.calls_resolved");
        let Some((body, theirs)) = fa.body_run(call, idx, scope).and_then(|at| pass.body(at, &None, &File::Asker(fa))) else { continue };
        let needs = pass.solve(body, theirs);
        let receiver = usize::from(matches!(call.kind, RefKind::MethodCall { .. }));
        for (i, arg) in args.iter().enumerate() {
            // Past a list no place is known.
            let CallArg::One(WitnessAttachment::Expr(at)) = arg else { break };
            let mut asked = needs.iter().filter(|n| usize::from(n.slot) == i + receiver).peekable();
            if asked.peek().is_none() {
                continue;
            }
            count("needs.arguments_typed");
            let Some(top) = fa.expr_top(*at, Some(idx)) else { continue };
            if let Some(n) = asked.find(|n| top.dies_used(&n.by, &order)) {
                out.push(BrokenNeed {
                    at: *at,
                    nth: i + 1,
                    called: call.target_name.clone(),
                    is: fa.expr_type_whole(*at, Some(idx)).and_then(|t| fa.shown(t, Some(idx))),
                    by: n.by.clone(),
                    handed_on: n.handed_on.clone(),
                });
            }
        }
    }
    out
}
