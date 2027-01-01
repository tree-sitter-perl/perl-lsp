//! Perl's control structure, read from `queries/perl/ctl.scm` into a
//! [`ControlView`]: the same vocabulary every pack document speaks, so the
//! join builder reads one shape for every language (`docs/adr/cfg-tier.md`).

use crate::build::query_extract::{Capture, CtlCap};
use crate::build::query_run::{each_match, From, Matcher};
use crate::cst::{Kind, NodeExt};
use crate::model::file_analysis::{Arm, ArmRole, CallableBody, Catches, Construct, ControlKind, ControlView, LabelledStatement, Leave, LeaveKind, LeaveTarget, LoadRuns, Span};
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
    let mut labels: HashMap<&'s str, u32> = HashMap::new();
    let mut label = |view: &mut ControlView, text: &'s str| -> u32 {
        *labels.entry(text).or_insert_with(|| {
            view.labels.push(text.to_string());
            (view.labels.len() - 1) as u32
        })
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
                    CtlCap::Landing => {
                        if let Some(LeaveTarget::Label(label)) = target {
                            view.landings.push(LabelledStatement { span, label });
                        }
                    }
                    CtlCap::Body | CtlCap::BodyHoisted => {
                        view.bodies.push(CallableBody { span, opens: span.start, readable: true, hoisted: cap == CtlCap::BodyHoisted, made_before: None })
                    }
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
                CtlCap::ElseThrows => {
                    let arm = Span { start: span.end, end: span.end };
                    view.leaves.push(Leave { span: arm, kind: LeaveKind::Throw, target: LeaveTarget::default() });
                    view.constructs[ix].arms.push(Arm { span: arm, role: ArmRole::When(false), tail: arm.end });
                    continue;
                }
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
                CtlCap::Then | CtlCap::ThenRest => ArmRole::When(true),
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
            let span = match cap {
                CtlCap::ThenRest => m.iter().find(|c| c.0 == CtlCap::Cond).map_or(span, |cond| Span { start: cond.2.end, ..span }),
                _ => span,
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
    let mut tried: Vec<Span> = view
        .constructs
        .iter()
        .filter(|c| matches!(c.kind, ControlKind::Try { .. }))
        .flat_map(|c| c.arms.iter().map(|a| a.span))
        .collect();
    tried.sort_by_key(|t| (t.start, std::cmp::Reverse(t.end)));
    view.raises.sort_by_key(|r| (r.start, r.end));
    // Arms nest, so of those starting ahead of a raise the one ending last
    // holds it if any does.
    let (mut next, mut reach) = (0, None);
    view.raises.retain(|r| {
        while let Some(t) = tried.get(next).filter(|t| t.start <= r.start) {
            reach = reach.max(Some(t.end));
            next += 1;
        }
        reach >= Some(r.end)
    });
    view.raises.dedup();
    view
}

/// Every place `node` may die at, at any depth, as [`control_view`] reads
/// a capture. It runs the whole document and keeps the raises: a second,
/// raise-only compile of the document costs every process about as much
/// as the first, and a deep search runs only inside a `try` arm.
fn raises_in<'t, 's>(syntax: &crate::cst::SyntaxForest<'t>, node: Node<'t>, source: &'s [u8]) -> Vec<Vec<(CtlCap, usize, Span, &'s str, Point)>> {
    let (query, caps) = ctl_query();
    let mut out = Vec::new();
    each_match(query, node, source, From::Tree, |m| {
        for c in m.captures.iter().filter(|c| caps[c.index as usize] == CtlCap::Raise) {
            out.push(captured(syntax, [(CtlCap::Raise, c.node)], source));
        }
    });
    out
}

/// One match's captures as [`control_view`] reads them.
fn captured<'t, 's>(syntax: &crate::cst::SyntaxForest<'t>, caps: impl IntoIterator<Item = (CtlCap, Node<'t>)>, source: &'s [u8]) -> Vec<(CtlCap, usize, Span, &'s str, Point)> {
    caps.into_iter()
        .map(|(c, n)| {
            // A capture is a raw read: an arm spelled `(do { … })` is the
            // `do`, as `field` would hand it over.
            let n = crate::cst::ungrouped(n);
            let span = super::node_to_span(n);
            // An arm ends with its last statement; a bare block is its own
            // arm, and as a construct it ends where it does.
            let tail = match n.kind_of() {
                Kind::Block => syntax.block_tail(n),
                Kind::BlockStatement if c.is_arm() => syntax.block_tail(n),
                _ => syntax.value_end(n),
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
    syntax: &crate::cst::SyntaxForest<'t>,
    nodes: impl IntoIterator<Item = Node<'t>>,
    source: &[u8],
    gate: impl Fn(Node<'t>) -> Option<Node<'t>>,
) -> ControlView {
    let mut walk = ViewWalk::new(syntax);
    walk.walk(nodes, source, &gate);
    walk.finish()
}

/// A control view gathered over several walks: the statements around the
/// writes and tests a file joins, then the bodies of the callables their
/// gates call, each walk adding what it finds.
pub(super) struct ViewWalk<'s, 'f, 't> {
    syntax: &'f crate::cst::SyntaxForest<'t>,
    out: Vec<Vec<(CtlCap, usize, Span, &'s str, Point)>>,
    seen: std::collections::HashSet<usize>,
    gates: Vec<Span>,
    bodies: Vec<CallableBody>,
    conds: Vec<Node<'t>>,
}

impl<'s, 'f, 't> ViewWalk<'s, 'f, 't> {
    pub(super) fn new(syntax: &'f crate::cst::SyntaxForest<'t>) -> Self {
        ViewWalk { syntax, out: Vec::new(), seen: Default::default(), gates: Vec::new(), bodies: Vec::new(), conds: Vec::new() }
    }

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
    pub(super) fn walk(
        &mut self,
        nodes: impl IntoIterator<Item = Node<'t>>,
        source: &'s [u8],
        gate: &dyn Fn(Node<'t>) -> Option<Node<'t>>,
    ) -> Vec<Node<'t>> {
        use crate::cst::NodeExt;
        let (query, caps) = ctl_query();
        let mut matcher = Matcher::default();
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
                work.extend(last.filter(|n| self.syntax.value_end(*n) == self.syntax.value_end(node)));
            }
            matcher.each(query, node, source, From::Node, |m| {
                for c in m.captures.iter() {
                    // A bare block runs its statements where it stands, with
                    // no arm between them and the code around it.
                    if matches!(caps[c.index as usize], CtlCap::Block | CtlCap::BlockNext | CtlCap::BlockReturn) {
                        work.extend(statements_of(c.node));
                        continue;
                    }
                    if caps[c.index as usize] == CtlCap::Cond {
                        let cond = crate::cst::ungrouped(c.node);
                        self.conds.push(cond);
                        tests.push(cond);
                    }
                    if !caps[c.index as usize].is_arm() {
                        continue;
                    }
                    // A tried arm may die anywhere inside it, not only at a
                    // statement the walk roots a match at.
                    if matches!(caps[c.index as usize], CtlCap::TryBody | CtlCap::TryCatch | CtlCap::TryElse | CtlCap::TryFinally) {
                        self.out.extend(raises_in(self.syntax, c.node, source));
                    }
                    if c.node.is(Kind::Block) {
                        work.extend(statements_of(c.node));
                    } else {
                        // A match roots at the arm's value, not at a paren
                        // around it.
                        work.push(crate::cst::ungrouped(c.node));
                    }
                }
                self.out.push(captured(self.syntax, m.captures.iter().map(|c| (caps[c.index as usize], c.node)), source));
            });
        }
        gates
    }

    /// Records a callable's body the walk follows into.
    pub(super) fn body(&mut self, body: Node<'t>, hoisted: bool, made_before: Option<Point>) {
        let span = crate::cst::node_to_span(body);
        let opens = body.child(0).map_or(span.start, |brace| brace.end_position());
        self.bodies.push(CallableBody { span, opens, readable: !body.has_error(), hoisted, made_before });
    }

    /// Adds `sub {…}`, which `call` runs before it returns, as the
    /// constructs that say how: a branch (`Maybe`) or a loop (`Many`) at the
    /// call, a quiet try where a death in it ends there (`catches`), and its
    /// body a block a `return` leaves for what follows it.
    /// Returns the gates in the body, as [`Self::walk`] does.
    pub(super) fn runs_now(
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
            Runs::Maybe => self.out.push(captured(self.syntax, [(CtlCap::Branch, call), (CtlCap::Then, sub)], source)),
            Runs::Many => self.out.push(captured(self.syntax, [(CtlCap::LoopThrough, call), (CtlCap::LoopBody, sub)], source)),
            Runs::Once | Runs::Later => {}
        }
        if !matches!(runs, Runs::Once | Runs::Later) {
            around = sub;
        }
        if catches {
            self.out.push(captured(self.syntax, [(CtlCap::TryQuiet, around), (CtlCap::TryBody, body)], source));
            self.out.extend(raises_in(self.syntax, body, source));
        }
        self.out.push(captured(self.syntax, [(CtlCap::BlockReturn, body), (CtlCap::LoopBody, body)], source));
        self.walk(statements_of(body), source, gate)
    }

    /// Every test it found.
    pub(super) fn conds(&mut self) -> Vec<Node<'t>> {
        std::mem::take(&mut self.conds)
    }

    pub(super) fn finish(self) -> ControlView {
        let mut view = control_view(self.out);
        view.gates = self.gates;
        view.bodies = self.bodies;
        view
    }
}

/// The statements a block runs, each with the statement it labels and the
/// expression it holds: where a construct, a leave or a gate can sit with no
/// arm between it and the block.
pub(super) fn statements_of(block: Node<'_>) -> Vec<Node<'_>> {
    use crate::cst::{Field, NodeExt};
    let mut out = Vec::new();
    for mut stmt in block.elements() {
        out.push(stmt);
        while let Some(labelled) = stmt.field(Field::Statement).filter(|_| stmt.is(Kind::StatementLabel)) {
            stmt = labelled;
            out.push(stmt);
        }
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
    /// The parts a visited construct names each node as.
    claims: std::cell::RefCell<HashMap<crate::cst::NodeId, Vec<Claim<'t>>>>,
    visited: std::cell::RefCell<std::collections::HashSet<crate::cst::NodeId>>,
    pub(super) kept: KeptClimbs<'t>,
}

/// Every answer the builder keeps for the nodes a climb passed, apart from
/// those the walk's own scopes and writes give (`Builder::scopes_around`,
/// `written_around`). A plugin states a construct while the walk runs
/// (`ControlRoles::runs_now`), which can change any answer inside it.
#[derive(Default)]
pub(super) struct KeptClimbs<'t> {
    arms_in_sub: crate::cst::Climbed<Option<Claim<'t>>>,
    arms_in_block: crate::cst::Climbed<Extent<'t>>,
    late: crate::cst::Climbed<Late>,
    returns: crate::cst::Climbed<Option<ReturnsFrom<'t>>>,
    /// What the conditions in force prove at each node asked about.
    pub(super) in_force: crate::cst::Climbed<super::demand::InForce<'t>>,
    /// The demand on each node asked about ([`super::Builder::call_demand`]).
    pub(super) demands: crate::cst::Climbed<Option<crate::model::witnesses::SiteDemand>>,
    /// Whether a node's value goes to the caller ([`super::Builder::is_returned_value`]).
    pub(super) returned: crate::cst::Climbed<bool>,
    /// The block a node runs in, and whether it always does
    /// ([`super::Builder::block_localizing`]).
    pub(super) run_in: crate::cst::Climbed<Option<(Node<'t>, bool)>>,
    /// What a jump at each node asked about ends, with a label and without
    /// ([`super::Builder::jumps_out_of`]).
    pub(super) turned_by: crate::cst::Climbed<[Option<crate::cst::NodeId>; 2]>,
    /// Whether a node's value is kept ([`super::Builder::value_is_held`]).
    pub(super) held: crate::cst::Climbed<bool>,
    /// Whether a node's value is its callable's ([`super::Builder::is_tail_statement`]).
    pub(super) tails: crate::cst::Climbed<bool>,
}

impl KeptClimbs<'_> {
    /// Forgets what is kept inside `call`. Every field is named: a new one
    /// does not compile until it is forgotten too.
    fn forget_inside(&self, call: crate::cst::SyntaxNode<'_, '_>) {
        let KeptClimbs { arms_in_sub, arms_in_block, late, returns, in_force, demands, returned, run_in, turned_by, held, tails } = self;
        arms_in_sub.forget_inside(call);
        arms_in_block.forget_inside(call);
        late.forget_inside(call);
        returns.forget_inside(call);
        in_force.forget_inside(call);
        demands.forget_inside(call);
        returned.forget_inside(call);
        run_in.forget_inside(call);
        turned_by.forget_inside(call);
        held.forget_inside(call);
        tails.forget_inside(call);
    }
}

/// A node as a part of a construct around it, or of itself.
#[derive(Clone, Copy)]
pub(super) struct Claim<'t> {
    /// The construct. Of two around one node, the later id is the inner.
    by: crate::cst::NodeId,
    part: Part<'t>,
}

/// What a fact observed at a node can hold over: the conditional arm around
/// it, inside the block it sits in, and that block.
#[derive(Clone, Copy, Default)]
struct Extent<'t> {
    arm: Option<Claim<'t>>,
    block: Option<Node<'t>>,
}

/// The parts around a node that run after what is written after them, up to
/// its statement, innermost first. `None`: inside nothing that runs in order.
type Late = Option<Option<std::rc::Rc<LatePart>>>;

pub(super) struct LatePart {
    end: Point,
    construct_end: Point,
    outer: Option<std::rc::Rc<LatePart>>,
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
    matches!(c, CtlCap::Branch | CtlCap::Loop | CtlCap::LoopOnce | CtlCap::LoopThrough | CtlCap::Try | CtlCap::TryQuiet | CtlCap::BlockReturn)
}

impl<'t> ControlRoles<'t> {
    pub(crate) fn new(source: &'t [u8]) -> Self {
        ControlRoles { source, parts: Default::default(), stated: Default::default(), in_place: Default::default(), claims: Default::default(), visited: Default::default(), kept: Default::default() }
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
        let (Some(call), Some(sub_at), Some(body_at)) = (syn.lift(call), syn.lift(sub), syn.lift(body)) else { return };
        let (call_id, sub_id, body_id) = (call.id(), sub_at.id(), body_at.id());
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
        drop(stated);
        for at in [call_id, sub_id, body_id] {
            self.visited.borrow_mut().remove(&at);
        }
        self.kept.forget_inside(call);
    }

    /// The parts constructs around `n`, and `n` itself, name it as. Whoever
    /// climbs reaches the constructs first, so each has named its own.
    pub(super) fn claims(&self, syn: &crate::cst::SyntaxForest<'t>, n: crate::cst::SyntaxNode<'_, 't>) -> Vec<Claim<'t>> {
        for at in n.up().into_iter().chain([n]) {
            if self.visited.borrow_mut().insert(at.id()) {
                let mut claims = self.claims.borrow_mut();
                for part in self.parts(syn, at).iter() {
                    let named = claims.entry(part.id).or_default();
                    if !named.iter().any(|c| c.by == at.id() && c.part.cap == part.cap && c.part.construct == part.construct) {
                        named.push(Claim { by: at.id(), part: *part });
                    }
                }
            }
        }
        self.claims.borrow().get(&n.id()).cloned().unwrap_or_default()
    }

    /// The branches `n` is an arm of, each as its id, its condition and
    /// whether the condition holds in `n`.
    pub(super) fn branch_arms(&self, syn: &crate::cst::SyntaxForest<'t>, n: crate::cst::SyntaxNode<'_, 't>) -> Vec<(crate::cst::NodeId, (Node<'t>, bool))> {
        let mut out = Vec::new();
        for c in self.claims(syn, n) {
            if c.part.construct != Some(CtlCap::Branch) || !c.part.cap.is_arm() || out.iter().any(|(by, _)| *by == c.by) {
                continue;
            }
            let Some(at) = std::iter::successors(Some(n), |n| n.up()).find(|p| p.id() == c.by) else { continue };
            if let Some((Some(cond), arms)) = branch_parts(&self.parts(syn, at)) {
                out.extend(arms.iter().find(|(_, arm)| arm.id() == n.ts().id()).map(|&(holds, _)| (c.by, (cond, holds))));
            }
        }
        out
    }

    /// The innermost construct's arm `n` is.
    fn arm_claim(&self, syn: &crate::cst::SyntaxForest<'t>, n: crate::cst::SyntaxNode<'_, 't>) -> Option<Claim<'t>> {
        // Of two parts one construct states, the first stands.
        self.claims(syn, n).into_iter().filter(|c| c.part.cap.is_arm()).reduce(|a, b| if b.by > a.by { b } else { a })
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
        if let Some(found) = self.parts.borrow().get(&at.id()) {
            return found.clone();
        }
        let (query, caps) = ctl_query();
        let mut out = Vec::new();
        each_match(query, at.ts(), self.source, From::Node, |m| {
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
        });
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
    roles.kept.returns.from(
        syn.lift(node)?,
        |p| crate::cst::is_callable_boundary(p.kind_of()),
        |n, above| {
            let p = n.up()?;
            if crate::cst::is_callable_boundary(p.kind_of()) {
                return Some(ReturnsFrom::Callable(p.ts()));
            }
            let left = |c: &Claim<'t>| c.by == p.id() && c.part.construct == Some(CtlCap::BlockReturn);
            if roles.claims(syn, n).iter().any(left) {
                return Some(ReturnsFrom::Block(p.ts()));
            }
            above.flatten()
        },
    )
}

/// The arm the document declares, between `node` and its callable (or the
/// file), that holds `node`: the innermost construct around it whose arm
/// lies on the climb. `None` = `node` runs whenever its callable does.
/// Scope-crossing conditionality (a write inside a closure relative to an
/// outer variable's scope) is the caller's check.
pub(super) fn arm_around<'t>(syn: &crate::cst::SyntaxForest<'t>, roles: &ControlRoles<'t>, node: Node<'t>) -> Option<Node<'t>> {
    let arm = roles.kept.arms_in_sub.from(
        syn.lift(node)?,
        |p| roles.bounds(p) || p.kind_of::<Kind>() == Kind::SourceFile,
        |n, above| inner(roles.arm_claim(syn, n), above.flatten()),
    );
    arm.map(|c| c.part.node)
}

/// Whether `node` runs whenever its callable (or the file) does, a body
/// that runs to its end aside: no branch, handler or loop that may make no
/// pass stands between them. A `foreach` over a list written out makes one.
pub(super) fn always_runs<'t>(syn: &crate::cst::SyntaxForest<'t>, roles: &ControlRoles<'t>, node: Node<'t>) -> bool {
    let Some(start) = syn.lift(node) else { return false };
    std::iter::successors(Some(start), |n| n.up().filter(|p| !roles.bounds(*p))).all(|n| roles.claims(syn, n).iter().all(|c| !may_skip(syn, roles, n, c)))
}

/// Whether the construct `c` names `at` an arm of may run without it.
fn may_skip<'t>(syn: &crate::cst::SyntaxForest<'t>, roles: &ControlRoles<'t>, at: crate::cst::SyntaxNode<'_, 't>, c: &Claim<'t>) -> bool {
    use crate::cst::NodeExt;
    let certain = match c.part.construct {
        Some(CtlCap::Branch) => false,
        Some(CtlCap::Loop | CtlCap::LoopThrough) => std::iter::successors(at.up(), |p| p.up()).find(|p| p.id() == c.by).is_some_and(|by| {
            roles
                .parts(syn, by)
                .iter()
                .filter(|p| p.cap == CtlCap::LoopList)
                .any(|p| match crate::cst::is_list_literal(p.node) {
                    true => p.node.elements().next().is_some_and(crate::cst::is_literal_value),
                    false => crate::cst::is_literal_value(p.node),
                })
        }),
        _ => !matches!(c.part.cap, CtlCap::TryCatch),
    };
    c.part.cap.is_arm() && !certain
}

/// Whether the load at `node` runs whenever its file does. `numbered` gives
/// the file's branch at a node its number.
pub(super) fn load_runs<'t>(
    syn: &crate::cst::SyntaxForest<'t>,
    roles: &ControlRoles<'t>,
    node: Node<'t>,
    numbered: impl FnOnce(crate::cst::NodeId) -> u16,
) -> LoadRuns {
    // The innermost arm that may be passed over, and the outermost branch
    // with one.
    let (mut arm, mut stmt) = (None, None);
    for n in std::iter::successors(syn.lift(node), |n| n.up()) {
        if crate::cst::is_callable_boundary(n.kind_of()) {
            return LoadRuns::Maybe;
        }
        for c in roles.claims(syn, n).iter() {
            // A load that fails in a tried body leaves the file running.
            if c.part.cap == CtlCap::TryBody {
                return LoadRuns::Maybe;
            }
            if may_skip(syn, roles, n, c) {
                arm = arm.or(Some(c.part.node));
                stmt = Some(c.by);
            }
        }
    }
    let (Some(arm), Some(stmt)) = (arm, stmt) else { return LoadRuns::Always };
    let Some(at) = std::iter::successors(syn.lift(node), |n| n.up()).find(|n| n.id() == stmt) else { return LoadRuns::Maybe };
    let chain = branch_chain(syn, roles, at.ts());
    let nth = chain.iter().position(|a| a.block.id() == arm.id());
    match (nth, chain.last()) {
        (Some(nth), Some(CondArm { cond: None, .. })) if chain.len() > 1 => {
            LoadRuns::OnArm { of: numbered(stmt), nth: nth as u16, arms: chain.len() as u16 }
        }
        _ => LoadRuns::Maybe,
    }
}

/// What a fact observed at `node` can hold over: the conditional arm around
/// it, else the block (or file) it runs in. The climb for the arm ends at
/// that block: inside it the block has, by construction, run.
pub(super) fn extent_of<'t>(syn: &crate::cst::SyntaxForest<'t>, roles: &ControlRoles<'t>, node: Node<'t>) -> Option<Node<'t>> {
    let is_block = |p: crate::cst::SyntaxNode<'_, 't>| matches!(p.kind_of(), Kind::Block | Kind::SourceFile);
    let found = roles.kept.arms_in_block.from(syn.lift(node)?, is_block, |n, above| {
        let above = match n.up() {
            Some(p) if is_block(p) => Extent { arm: None, block: Some(p.ts()) },
            Some(p) if roles.bounds(p) => Extent { arm: None, ..above.unwrap_or_default() },
            _ => above.unwrap_or_default(),
        };
        Extent { arm: inner(roles.arm_claim(syn, n), above.arm), ..above }
    });
    found.arm.map(|c| c.part.node).or(found.block)
}

fn inner<'t>(own: Option<Claim<'t>>, above: Option<Claim<'t>>) -> Option<Claim<'t>> {
    match (own, above) {
        (Some(own), Some(above)) if above.by > own.by => Some(above),
        (own, above) => own.or(above),
    }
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
    let is_block = |p: crate::cst::SyntaxNode<'_, 't>| matches!(p.kind_of(), Kind::Block | Kind::SourceFile);
    let start = syn.lift(node)?;
    // A statement is held by its block, not by one that runs in order.
    if start.up().is_none_or(is_block) {
        return None;
    }
    let late = roles.kept.late.from(
        start,
        |p| p.up().is_none_or(is_block) || roles.bounds(p),
        |n, above| {
            let p = n.up()?;
            if roles.bounds(p) {
                return None;
            }
            // A bound right under the statement is not passed either way.
            let mut outer = match p.up().is_none_or(is_block) {
                true => None,
                false => above.flatten()?,
            };
            let mut claims: Vec<Claim<'t>> = roles.claims(syn, n).into_iter().filter(|c| c.part.cap == CtlCap::OrderLate && c.by < n.id()).collect();
            claims.sort_by_key(|c| c.by);
            for c in claims {
                let end = c.part.node.end_position();
                let around = std::iter::successors(n.up(), |p| p.up()).find(|p| p.id() == c.by)?;
                outer = Some(std::rc::Rc::new(LatePart { end, construct_end: around.ts().end_position(), outer }));
            }
            Some(outer)
        },
    )?;
    let mut past = node.end_position();
    let mut within = Vec::new();
    for part in std::iter::successors(late.as_deref(), |l| l.outer.as_deref()) {
        if past < part.end {
            within.push(Span { start: past, end: part.end });
        }
        past = past.max(part.construct_end);
    }
    Some(RunsAfter { within, past })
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
        CtlCap::LeaveRedo => LeaveKind::Redo,
        CtlCap::LeaveJump => LeaveKind::Jump,
        _ => return None,
    })
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod tests;
