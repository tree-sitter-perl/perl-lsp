//! Perl's control structure, read from `queries/perl/ctl.scm` into a
//! [`ControlView`]: the same vocabulary every pack document speaks, so the
//! join builder reads one shape for every language (`docs/adr/cfg-tier.md`).

use crate::build::query_extract::{Capture, CtlCap};
use crate::cst::{Kind, NodeExt};
use crate::model::file_analysis::{Arm, ArmRole, CallableBody, Catches, Construct, ControlKind, ControlView, Leave, LeaveKind, LeaveTarget, Span};
use std::collections::HashMap;
use tree_sitter::{Node, Point, Query};

static CTL_SCM: &str = include_str!("../../../queries/perl/ctl.scm");


/// The compiled control document, compiled once, with each capture id's
/// parsed `Capture`. The document is compiled into the binary, so a capture
/// outside the `@ctl` family is a constant defect and panics on first use.
pub(super) fn ctl_query() -> (&'static Query, &'static [CtlCap]) {
    use std::sync::OnceLock;
    static CTL_QUERY: OnceLock<(Query, Vec<CtlCap>)> = OnceLock::new();
    let (query, caps) = CTL_QUERY.get_or_init(|| {
        let lang: tree_sitter::Language = ts_parser_perl::LANGUAGE.into();
        let query = Query::new(&lang, CTL_SCM).expect("queries/perl/ctl.scm compiles");
        let caps = query
            .capture_names()
            .iter()
            .map(|n| match Capture::parse(n) {
                Ok(Capture::Ctl(c)) => c,
                _ => panic!("queries/perl/ctl.scm: `@{n}` is not a `@ctl` capture"),
            })
            .collect();
        (query, caps)
    });
    (query, caps)
}

/// Force the control document to compile now, off the parallel per-file path.
pub(crate) fn warm_ctl_query() {
    let _ = ctl_query();
}

/// The view over one file's matches of a control document, each match its
/// captures as `(capture, node id, span, text)`; only a name or a count
/// needs its text. Arms group by the construct their pattern captures, so
/// a construct several patterns describe (an `if` with an `else`) is one
/// construct. Every language's document reads through this one grouping.
pub(crate) fn control_view<'s>(matches: impl IntoIterator<Item = Vec<(CtlCap, usize, Span, &'s str, Point)>>) -> ControlView {
    let mut view = ControlView::default();
    let mut by_node: HashMap<usize, usize> = HashMap::new();
    let label = |view: &mut ControlView, text: &str| -> u32 {
        match view.labels.iter().position(|l| l == text) {
            Some(i) => i as u32,
            None => {
                view.labels.push(text.to_string());
                (view.labels.len() - 1) as u32
            }
        }
    };
    for m in matches {
        let construct = m.iter().find_map(|&(cap, id, span, _, tail)| {
            let kind = match cap {
                CtlCap::Branch => ControlKind::Branch,
                CtlCap::Loop => ControlKind::Loop { once: false, catches: Catches::Both },
                CtlCap::LoopOnce => ControlKind::Loop { once: true, catches: Catches::Both },
                CtlCap::LoopThrough => ControlKind::Loop { once: false, catches: Catches::Nothing },
                CtlCap::Block => ControlKind::Block { catches: Catches::Break },
                CtlCap::BlockNext => ControlKind::Block { catches: Catches::Both },
                CtlCap::BlockReturn => ControlKind::Block { catches: Catches::Return },
                CtlCap::BlockThrough => ControlKind::Block { catches: Catches::Nothing },
                CtlCap::Try => ControlKind::Try { quiet: false },
                CtlCap::TryQuiet => ControlKind::Try { quiet: true },
                _ => return None,
            };
            Some((id, span, kind, tail))
        });
        let Some((node, at, kind, tail)) = construct else {
            let target = m.iter().find_map(|&(cap, _, _, text, _)| match cap {
                CtlCap::Label => Some(LeaveTarget::Label(label(&mut view, text))),
                CtlCap::Levels => text.trim().parse().ok().map(LeaveTarget::Levels),
                _ => None,
            });
            for &(cap, _, span, _, _) in &m {
                match cap {
                    CtlCap::Body => view.bodies.push(CallableBody { span, readable: true, hoisted: false, made_before: None }),
                    CtlCap::Gate => view.gates.push(span),
                    CtlCap::Raise => view.raises.push(span),
                    _ => {
                        if let Some(kind) = leave_kind(cap) {
                            view.leaves.push(Leave { span, kind, target: target.unwrap_or_default() });
                        }
                    }
                }
            }
            continue;
        };
        let ix = *by_node.entry(node).or_insert_with(|| {
            view.constructs.push(Construct { span: at, tail, kind, cond: None, cond_tail: None, until: false, iterates: None, arms: Vec::new(), label: None });
            view.constructs.len() - 1
        });
        // A body that runs before its first test says so in one pattern.
        if matches!(kind, ControlKind::Loop { once: true, .. }) {
            view.constructs[ix].kind = kind;
        }
        for &(cap, _, span, text, tail) in &m {
            let role = match cap {
                CtlCap::Cond => {
                    let c = &mut view.constructs[ix];
                    if c.cond.is_none() {
                        (c.cond, c.cond_tail) = (Some(span), Some(tail));
                    }
                    continue;
                }
                CtlCap::LoopList => {
                    view.constructs[ix].iterates.get_or_insert(span);
                    continue;
                }
                CtlCap::LoopUntil => {
                    view.constructs[ix].until = true;
                    continue;
                }
                CtlCap::Label => {
                    let name = label(&mut view, text);
                    view.constructs[ix].label = Some(name);
                    continue;
                }
                CtlCap::Then => ArmRole::When(true),
                CtlCap::Else => ArmRole::When(false),
                CtlCap::ElseUnset => ArmRole::Unset,
                CtlCap::LoopBody => ArmRole::Body,
                CtlCap::LoopStep => ArmRole::Step,
                CtlCap::TryBody => ArmRole::Tried,
                CtlCap::TryCatch => ArmRole::Handler,
                CtlCap::TryElse => ArmRole::Settled,
                CtlCap::TryFinally => ArmRole::Finally,
                _ => continue,
            };
            let arm = Arm { span, role, tail };
            let c = &mut view.constructs[ix];
            if !c.arms.contains(&arm) {
                c.arms.push(arm);
            }
        }
    }
    view.constructs.sort_by_key(|c| (c.span.start.row, c.span.start.column, std::cmp::Reverse((c.span.end.row, c.span.end.column))));
    // Only a try's arms unwind to a handler.
    let tried: Vec<Span> = view
        .constructs
        .iter()
        .filter(|c| matches!(c.kind, ControlKind::Try { .. }))
        .flat_map(|c| c.arms.iter().map(|a| a.span))
        .collect();
    view.raises.retain(|r| tried.iter().any(|t| t.start <= r.start && r.end <= t.end));
    view.raises.sort_by_key(|r| (r.start, r.end));
    view.raises.dedup();
    view
}

/// Every place `node` may die at, at any depth, as [`control_view`] reads
/// a capture. It runs the whole document and keeps the raises: a second,
/// raise-only compile of the document costs every process about as much
/// as the first, and a deep search runs only inside a `try` arm.
fn raises_in<'s>(node: Node<'_>, source: &'s [u8]) -> Vec<Vec<(CtlCap, usize, Span, &'s str, Point)>> {
    use tree_sitter::StreamingIterator;
    let (query, caps) = ctl_query();
    let mut cursor = tree_sitter::QueryCursor::new();
    let mut out = Vec::new();
    let mut it = cursor.matches(query, node, source);
    while let Some(m) = it.next() {
        for c in m.captures.iter().filter(|c| caps[c.index as usize] == CtlCap::Raise) {
            out.push(captured([(CtlCap::Raise, c.node)], source));
        }
    }
    out
}

/// One match's captures as [`control_view`] reads them.
fn captured<'t, 's>(caps: impl IntoIterator<Item = (CtlCap, Node<'t>)>, source: &'s [u8]) -> Vec<(CtlCap, usize, Span, &'s str, Point)> {
    caps.into_iter()
        .map(|(c, n)| {
            // A capture is a raw read: an arm spelled `(do { … })` is the
            // `do`, as `field` would hand it over.
            let n = crate::cst::ungrouped(n);
            let span = super::node_to_span(n);
            // An arm ends with its last statement; a bare block is its own
            // arm, and as a construct it ends where it does.
            let tail = match n.kind_of() {
                Kind::Block => n.elements().last().map_or(span.end, crate::cst::value_end),
                Kind::BlockStatement if c.is_arm() => n.elements().last().map_or(span.end, crate::cst::value_end),
                _ => crate::cst::value_end(n),
            };
            let text = match c {
                CtlCap::Label | CtlCap::Levels => n.utf8_text(source).unwrap_or(""),
                _ => "",
            };
            (c, n.id(), span, text, tail)
        })
        .collect()
}

/// One walk's view (`ViewWalk::walk`), `gate` naming its gates.
#[cfg(test)]
pub(super) fn control_view_with_gates<'t>(
    nodes: impl IntoIterator<Item = Node<'t>>,
    source: &[u8],
    gate: impl Fn(Node<'t>) -> Option<Node<'t>>,
) -> ControlView {
    let mut walk = ViewWalk::default();
    walk.walk(nodes, source, &gate);
    walk.finish()
}

/// A control view gathered over several walks: the statements around the
/// writes and tests a file joins, then the bodies of the callables their
/// gates call, each walk adding what it finds.
#[derive(Default)]
pub(super) struct ViewWalk<'s> {
    out: Vec<Vec<(CtlCap, usize, Span, &'s str, Point)>>,
    seen: std::collections::HashSet<usize>,
    gates: Vec<Span>,
    bodies: Vec<CallableBody>,
}

impl<'s> ViewWalk<'s> {
    /// Adds the constructs at `nodes`, and every statement a construct
    /// found there runs in its arms, down to the statements that leave:
    /// what decides whether an arm comes out at its end, and where a loop's
    /// `last` and `next` land. Each node is tried as a match's root and
    /// nothing below it starts one, so the cost is the nodes' own, not the
    /// file's. A construct's test is walked too, for the branches it leaves
    /// by (`A && B`). `gate` names the call a statement runs on its way
    /// through, which control comes back from only if its callee does
    /// ([`ControlView::gates`]); each is returned. What a test calls gates
    /// nothing.
    pub(super) fn walk<'t>(
        &mut self,
        nodes: impl IntoIterator<Item = Node<'t>>,
        source: &'s [u8],
        gate: &dyn Fn(Node<'t>) -> Option<Node<'t>>,
    ) -> Vec<Node<'t>> {
        use crate::cst::NodeExt;
        use tree_sitter::StreamingIterator;
        let (query, caps) = ctl_query();
        let mut cursor = tree_sitter::QueryCursor::new();
        cursor.set_max_start_depth(Some(0));
        let mut gates = Vec::new();
        let mut work: Vec<Node<'t>> = nodes.into_iter().collect();
        // Tests go last, so a node both a statement and part of a test (one
        // around a write) is gated as the statement.
        let mut tests: Vec<Node<'t>> = Vec::new();
        let mut in_test = false;
        loop {
            let node = match work.pop() {
                Some(node) => node,
                None if tests.is_empty() => break,
                None => {
                    in_test = true;
                    work.append(&mut tests);
                    continue;
                }
            };
            if !self.seen.insert(node.id()) {
                continue;
            }
            if let Some(call) = (!in_test).then(|| gate(node)).flatten() {
                self.gates.push(super::node_to_span(call));
                gates.push(call);
            }
            // The branch a test leaves by may stand under what the test
            // makes of it (`!(A && B)`), ending where the test does.
            if in_test && !crate::cst::is_callable_boundary(node.kind_of()) {
                let last = node.elements().last().map(crate::cst::ungrouped);
                work.extend(last.filter(|n| crate::cst::value_end(*n) == crate::cst::value_end(node)));
            }
            let mut it = cursor.matches(query, node, source);
            while let Some(m) = it.next() {
                for c in m.captures.iter() {
                    // A bare block runs its statements where it stands, with
                    // no arm between them and the code around it.
                    if matches!(caps[c.index as usize], CtlCap::Block | CtlCap::BlockNext | CtlCap::BlockReturn) {
                        work.extend(statements_of(c.node));
                        continue;
                    }
                    if caps[c.index as usize] == CtlCap::Cond {
                        tests.push(crate::cst::ungrouped(c.node));
                    }
                    if !caps[c.index as usize].is_arm() {
                        continue;
                    }
                    // A tried arm may die anywhere inside it, not only at a
                    // statement the walk roots a match at.
                    if matches!(caps[c.index as usize], CtlCap::TryBody | CtlCap::TryCatch | CtlCap::TryElse | CtlCap::TryFinally) {
                        self.out.extend(raises_in(c.node, source));
                    }
                    if c.node.is(Kind::Block) {
                        work.extend(statements_of(c.node));
                    } else {
                        // A match roots at the arm's value, not at a paren
                        // around it.
                        work.push(crate::cst::ungrouped(c.node));
                    }
                }
                self.out.push(captured(m.captures.iter().map(|c| (caps[c.index as usize], c.node)), source));
            }
        }
        gates
    }

    /// Records a callable's body the walk follows into.
    pub(super) fn body(&mut self, span: Span, readable: bool, hoisted: bool, made_before: Option<Point>) {
        self.bodies.push(CallableBody { span, readable, hoisted, made_before });
    }

    /// Adds `sub {…}`, which `call` runs before it returns, as the
    /// constructs that say how: a branch (`Maybe`) or a loop (`Many`) at the
    /// call, a quiet try where a death in it ends there (`catches`), and its
    /// body a block a `return` leaves for what follows it.
    /// Returns the gates in the body, as [`Self::walk`] does.
    pub(super) fn runs_now<'t>(
        &mut self,
        call: Node<'t>,
        sub: Node<'t>,
        runs: crate::build::plugin::Runs,
        catches: bool,
        source: &'s [u8],
        gate: &dyn Fn(Node<'t>) -> Option<Node<'t>>,
    ) -> Vec<Node<'t>> {
        use crate::build::plugin::Runs;
        use crate::cst::{Field, NodeExt};
        let Some(body) = sub.field(Field::Body).filter(|b| b.is(Kind::Block)) else { return Vec::new() };
        // A join is named by its construct's span, so no two of these may
        // share one: the call holds the outermost, the body the block. A
        // block-first argument's `sub` is as wide as its block, so a try
        // inside a branch or loop is the only one that sits on it.
        let mut around = call;
        match runs {
            Runs::Maybe => self.out.push(captured([(CtlCap::Branch, call), (CtlCap::Then, sub)], source)),
            Runs::Many => self.out.push(captured([(CtlCap::LoopThrough, call), (CtlCap::LoopBody, sub)], source)),
            Runs::Once | Runs::Later => {}
        }
        if !matches!(runs, Runs::Once | Runs::Later) {
            around = sub;
        }
        if catches {
            self.out.push(captured([(CtlCap::TryQuiet, around), (CtlCap::TryBody, body)], source));
            self.out.extend(raises_in(body, source));
        }
        self.out.push(captured([(CtlCap::BlockReturn, body), (CtlCap::LoopBody, body)], source));
        self.walk(statements_of(body), source, gate)
    }

    pub(super) fn finish(self) -> ControlView {
        let mut view = control_view(self.out);
        view.gates = self.gates;
        view.bodies = self.bodies;
        view
    }
}

/// The statements a block runs, each with the expression it holds: where a
/// construct, a leave or a gate can sit with no arm between it and the block.
pub(super) fn statements_of(block: Node<'_>) -> Vec<Node<'_>> {
    use crate::cst::NodeExt;
    let mut out = Vec::new();
    for stmt in block.elements() {
        out.push(stmt);
        if stmt.is(Kind::ExpressionStatement) {
            out.extend(crate::cst::nth_element(stmt, 0));
        }
    }
    out
}

/// Each construct's conditions and arms, as the control document states
/// them, read once per node: the first climb through a node runs the
/// document rooted there and keeps what it states, so every later climb
/// through it reads the node's parts instead of matching again.
pub(crate) struct ControlRoles<'t> {
    source: &'t [u8],
    parts: std::cell::RefCell<HashMap<crate::cst::NodeId, std::rc::Rc<[Part<'t>]>>>,
    /// Parts a plugin states (`ControlRoles::runs_now`), beside the
    /// document's.
    stated: std::cell::RefCell<HashMap<crate::cst::NodeId, Vec<Part<'t>>>>,
    /// The callables that run where they are written, which a climb
    /// passes through.
    in_place: std::cell::RefCell<std::collections::HashSet<crate::cst::NodeId>>,
}

/// A construct's condition or arm.
#[derive(Clone, Copy)]
struct Part<'t> {
    /// The captured node, a redundant paren around it peeled: an arm spelled
    /// `(do { … })` is the `do`, as the climb (which skips that paren) meets it.
    node: Node<'t>,
    id: crate::cst::NodeId,
    cap: CtlCap,
    /// The construct's own capture (`@ctl.branch`, `@ctl.loop`, …); none
    /// for an evaluation-order part.
    construct: Option<CtlCap>,
}

fn is_construct(c: CtlCap) -> bool {
    matches!(c, CtlCap::Branch | CtlCap::Loop | CtlCap::LoopOnce | CtlCap::Try | CtlCap::TryQuiet | CtlCap::BlockReturn)
}

impl<'t> ControlRoles<'t> {
    pub(crate) fn new(source: &'t [u8]) -> Self {
        ControlRoles { source, parts: Default::default(), stated: Default::default(), in_place: Default::default() }
    }

    /// States that `call` runs `sub {…}` before it returns, as its callback
    /// contract says: a branch (`Maybe`) or a loop (`Many`) at the call, a
    /// quiet try where a death in it ends there (`catches`), and
    /// its body a block that runs whenever the sub does. A climb then passes
    /// through the sub as through any construct.
    pub(crate) fn runs_now(&self, syn: &crate::cst::SyntaxForest<'t>, call: Node<'t>, sub: Node<'t>, runs: crate::build::plugin::Runs, catches: bool) {
        use crate::build::plugin::Runs;
        use crate::cst::{Field, NodeExt};
        let Some(body) = sub.field(Field::Body).filter(|b| b.is(Kind::Block)) else { return };
        let (Some(call_id), Some(sub_id), Some(body_id)) = (syn.lift(call), syn.lift(sub), syn.lift(body)) else { return };
        let (call_id, sub_id, body_id) = (call_id.id(), sub_id.id(), body_id.id());
        let mut stated = self.stated.borrow_mut();
        let part = |node: Node<'t>, id, cap, construct| Part { node, id, cap, construct: Some(construct) };
        match runs {
            Runs::Maybe => stated.entry(call_id).or_default().push(part(sub, sub_id, CtlCap::Then, CtlCap::Branch)),
            Runs::Many => stated.entry(call_id).or_default().push(part(sub, sub_id, CtlCap::LoopBody, CtlCap::LoopThrough)),
            Runs::Once | Runs::Later => {}
        }
        // Where `ViewWalk::runs_now` puts the try.
        let around = if matches!(runs, Runs::Once | Runs::Later) { call_id } else { sub_id };
        if catches {
            stated.entry(around).or_default().push(part(body, body_id, CtlCap::TryBody, CtlCap::TryQuiet));
        }
        stated.entry(body_id).or_default().push(part(body, body_id, CtlCap::LoopBody, CtlCap::BlockReturn));
        self.in_place.borrow_mut().insert(sub_id);
    }

    /// Whether a climb from inside stops at `p`: a callable's body runs
    /// when it is called, unless it runs where it is written.
    fn bounds(&self, p: crate::cst::SyntaxNode<'_, 't>) -> bool {
        crate::cst::is_callable_boundary(p.kind_of()) && !self.in_place.borrow().contains(&p.id())
    }

    /// What the document states about `at` as a construct, in the order
    /// its patterns state it.
    fn parts(&self, syn: &crate::cst::SyntaxForest<'t>, at: crate::cst::SyntaxNode<'_, 't>) -> std::rc::Rc<[Part<'t>]> {
        if let Some(stated) = self.stated.borrow().get(&at.id()) {
            let mut all: Vec<Part<'t>> = self.document_parts(syn, at).to_vec();
            all.extend(stated.iter().copied());
            return all.into();
        }
        self.document_parts(syn, at)
    }

    /// What the control document states about `at`, matched once.
    fn document_parts(&self, syn: &crate::cst::SyntaxForest<'t>, at: crate::cst::SyntaxNode<'_, 't>) -> std::rc::Rc<[Part<'t>]> {
        use tree_sitter::StreamingIterator;
        if let Some(found) = self.parts.borrow().get(&at.id()) {
            return found.clone();
        }
        let (query, caps) = ctl_query();
        let mut cursor = tree_sitter::QueryCursor::new();
        cursor.set_max_start_depth(Some(0));
        let mut out = Vec::new();
        let mut it = cursor.matches(query, at.ts(), self.source);
        while let Some(m) = it.next() {
            let construct = m.captures.iter().map(|c| caps[c.index as usize]).find(|&c| is_construct(c));
            for c in m.captures {
                let cap = caps[c.index as usize];
                if !(cap.is_arm() || matches!(cap, CtlCap::Cond | CtlCap::LoopList | CtlCap::OrderLate)) {
                    continue;
                }
                let node = crate::cst::ungrouped(c.node);
                let Some(id) = syn.lift(node).map(|n| n.id()) else { continue };
                out.push(Part { node, id, cap, construct });
            }
        }
        let out: std::rc::Rc<[Part<'t>]> = out.into();
        self.parts.borrow_mut().insert(at.id(), out.clone());
        out
    }
}

/// What a `return` ends.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReturnsFrom<'t> {
    /// The callable whose body it sits in, handing the value to the caller.
    Callable(Node<'t>),
    /// The expression whose block it leaves (`@ctl.block.return`, an
    /// `eval`), as that expression's value.
    Block(Node<'t>),
}

/// What a `return` at `node` ends: the innermost callable, or block a
/// `return` leaves, around it. `None` at file level.
pub(super) fn returns_from<'t>(syn: &crate::cst::SyntaxForest<'t>, roles: &ControlRoles<'t>, node: Node<'t>) -> Option<ReturnsFrom<'t>> {
    let start = syn.lift(node)?;
    let mut below = start.id();
    for p in start.ancestors() {
        if crate::cst::is_callable_boundary(p.kind_of()) {
            return Some(ReturnsFrom::Callable(p.ts()));
        }
        if roles.parts(syn, p).iter().any(|part| part.construct == Some(CtlCap::BlockReturn) && part.id == below) {
            return Some(ReturnsFrom::Block(p.ts()));
        }
        below = p.id();
    }
    None
}

/// How far [`arm_around`] climbs: to the enclosing sub (or file), or only
/// to the enclosing block. A fact that lands on the block's own scope asks
/// `Block`: inside the block, the block has, by construction, run.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ArmBound {
    Sub,
    Block,
}

/// The arm the document declares, between `node` and `bound`, that holds
/// `node`: the innermost construct around it whose arm lies on the climb.
/// `None` = `node` runs whenever its bound does. Scope-crossing
/// conditionality (a write inside a closure relative to an outer
/// variable's scope) is the caller's check.
pub(super) fn arm_around<'t>(syn: &crate::cst::SyntaxForest<'t>, roles: &ControlRoles<'t>, node: Node<'t>, bound: ArmBound) -> Option<Node<'t>> {
    let start = syn.lift(node)?;
    // The climb so far: an arm lies on it when it is one of these nodes.
    let mut path = vec![start.id()];
    // A construct that is its own arm (a bare block) holds itself.
    for part in roles.parts(syn, start).iter() {
        if part.cap.is_arm() && part.id == start.id() {
            return Some(part.node);
        }
    }
    for p in start.ancestors() {
        let kind: Kind = p.kind_of();
        if roles.bounds(p) || kind == Kind::SourceFile || (bound == ArmBound::Block && kind == Kind::Block) {
            return None;
        }
        for part in roles.parts(syn, p).iter() {
            if part.cap.is_arm() && (path.contains(&part.id) || part.id == p.id()) {
                return Some(part.node);
            }
        }
        path.push(p.id());
    }
    None
}

/// Where control goes on once `node` has run: its own end, unless a part
/// around it runs after what is written after it (`@ctl.order.late`: an
/// assignment's target, a modifier's statement, a C-style `for`'s step);
/// then the end of the innermost such part's construct, since a point
/// inside it may run before `node`. Only past that point does every path
/// that goes on carry what `node` did. The climb stops at the statement
/// around `node`; `None` inside nothing that runs in order (a callable's
/// boundary or a block reached first).
pub(super) fn runs_on_past<'t>(syn: &crate::cst::SyntaxForest<'t>, roles: &ControlRoles<'t>, node: Node<'t>) -> Option<tree_sitter::Point> {
    runs_after(syn, roles, node).map(|r| r.past)
}

/// What runs after `node`, in source order: the rest of each late part
/// around it ([`RunsAfter::within`]: a late part runs last in its
/// construct, so from where `node`'s run resumes to the part's end, and
/// on from its construct's end), then everything from [`RunsAfter::past`].
pub(super) struct RunsAfter {
    pub within: Vec<Span>,
    pub past: tree_sitter::Point,
}

pub(super) fn runs_after<'t>(syn: &crate::cst::SyntaxForest<'t>, roles: &ControlRoles<'t>, node: Node<'t>) -> Option<RunsAfter> {
    let start = syn.lift(node)?;
    let mut past = node.end_position();
    let mut within = Vec::new();
    let mut path = vec![start.id()];
    let mut climb = start.ancestors().peekable();
    while let Some(p) = climb.next() {
        let kind: Kind = p.kind_of();
        if roles.bounds(p) || kind == Kind::SourceFile || kind == Kind::Block {
            return None;
        }
        if let Some(late) = roles.parts(syn, p).iter().find(|part| part.cap == CtlCap::OrderLate && path.contains(&part.id)) {
            let end = late.node.end_position();
            if past < end {
                within.push(Span { start: past, end });
            }
            past = past.max(p.ts().end_position());
        }
        if climb.peek().is_none_or(|q| matches!(q.kind_of::<Kind>(), Kind::Block | Kind::SourceFile)) {
            return Some(RunsAfter { within, past });
        }
        path.push(p.id());
    }
    None
}

/// An arm a node lies in, with the construct holding it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ArmAround {
    pub arm: Span,
    pub construct: Span,
    /// The construct runs exactly one of its arms (a branch's then and
    /// else), so a point in another of its arms never sees this one run.
    pub exclusive: bool,
}

/// Every arm around `node` up to its callable, innermost first.
pub(super) fn arms_around<'t>(syn: &crate::cst::SyntaxForest<'t>, roles: &ControlRoles<'t>, node: Node<'t>) -> Vec<ArmAround> {
    let Some(start) = syn.lift(node) else { return Vec::new() };
    let mut path = vec![start.id()];
    let mut out: Vec<ArmAround> = Vec::new();
    for p in start.ancestors() {
        let kind: Kind = p.kind_of();
        if roles.bounds(p) || kind == Kind::SourceFile {
            break;
        }
        for part in roles.parts(syn, p).iter() {
            if !part.cap.is_arm() || !path.contains(&part.id) {
                continue;
            }
            let found = ArmAround {
                arm: crate::cst::node_to_span(part.node),
                construct: crate::cst::node_to_span(p.ts()),
                exclusive: matches!(part.cap, CtlCap::Then | CtlCap::Else | CtlCap::ElseUnset),
            };
            if !out.contains(&found) {
                out.push(found);
            }
        }
        path.push(p.id());
    }
    out
}

/// One arm of an `if`/`unless` chain.
#[derive(Clone, Copy)]
pub(super) struct CondArm<'a> {
    /// `None` for the trailing `else`.
    pub cond: Option<Node<'a>>,
    pub block: Node<'a>,
    /// The truth value `cond` must take for `block` to run: `false` only
    /// for the leading arm of an `unless`. An `else` arm carries `true`.
    pub enter: bool,
}

/// A branch statement's arms in order, as the document declares them: the
/// leading arm, each later branch's (an `elsif`), then the trailing `else`.
/// A branch's own arm comes first in source; the arm after it is either the
/// next branch of the chain or the `else`.
pub(super) fn branch_chain<'t>(syn: &crate::cst::SyntaxForest<'t>, roles: &ControlRoles<'t>, stmt: Node<'t>) -> Vec<CondArm<'t>> {
    let mut out = Vec::new();
    let mut at = stmt;
    while let Some((cond, arms)) = branch_at(syn, roles, at) {
        let Some(&(enter, block)) = arms.first() else { break };
        out.push(CondArm { cond, block, enter });
        let Some(&(_, next)) = arms.get(1) else { break };
        if branch_at(syn, roles, next).is_none() {
            out.push(CondArm { cond: None, block: next, enter: true });
            break;
        }
        at = next;
    }
    out
}

/// The branch `node` is: its condition, and each arm with whether the
/// condition holds there, in source order.
pub(super) fn branch_at<'t>(syn: &crate::cst::SyntaxForest<'t>, roles: &ControlRoles<'t>, node: Node<'t>) -> Option<(Option<Node<'t>>, Vec<(bool, Node<'t>)>)> {
    let at = syn.lift(node)?;
    branch_parts(&roles.parts(syn, at))
}

fn branch_parts<'t>(parts: &[Part<'t>]) -> Option<(Option<Node<'t>>, Vec<(bool, Node<'t>)>)> {
    let mut found = None;
    for part in parts.iter().filter(|p| p.construct == Some(CtlCap::Branch)) {
        let (cond, arms) = found.get_or_insert_with(|| (None, Vec::new()));
        match part.cap {
            CtlCap::Cond => *cond = cond.or(Some(part.node)),
            CtlCap::Then | CtlCap::Else | CtlCap::ElseUnset => {
                let holds = part.cap == CtlCap::Then;
                if !arms.iter().any(|&(_, n): &(bool, Node<'t>)| n == part.node) {
                    arms.push((holds, part.node));
                }
            }
            _ => {}
        }
    }
    let (cond, mut arms) = found?;
    arms.sort_by_key(|&(_, n)| n.start_byte());
    Some((cond, arms))
}

fn leave_kind(c: CtlCap) -> Option<LeaveKind> {
    Some(match c {
        CtlCap::LeaveReturn => LeaveKind::Return,
        CtlCap::LeaveThrow => LeaveKind::Throw,
        CtlCap::LeaveExit => LeaveKind::Exit,
        CtlCap::LeaveBreak => LeaveKind::Break,
        CtlCap::LeaveContinue => LeaveKind::Continue,
        CtlCap::LeaveJump => LeaveKind::Jump,
        _ => return None,
    })
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod tests;
