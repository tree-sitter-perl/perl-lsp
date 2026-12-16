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
            view.constructs.push(Construct { span: at, tail, kind, cond: None, iterates: None, arms: Vec::new(), label: None });
            view.constructs.len() - 1
        });
        // A body that runs before its first test says so in one pattern.
        if matches!(kind, ControlKind::Loop { once: true, .. }) {
            view.constructs[ix].kind = kind;
        }
        for &(cap, _, span, text, tail) in &m {
            let role = match cap {
                CtlCap::Cond => {
                    view.constructs[ix].cond.get_or_insert(span);
                    continue;
                }
                CtlCap::LoopList => {
                    view.constructs[ix].iterates.get_or_insert(span);
                    continue;
                }
                CtlCap::Label => {
                    let name = label(&mut view, text);
                    view.constructs[ix].label = Some(name);
                    continue;
                }
                CtlCap::Then => ArmRole::When(true),
                CtlCap::Else => ArmRole::When(false),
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
            use crate::cst::NodeExt;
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
    /// file's. `gate` names the call a statement runs on its way through,
    /// which control comes back from only if its callee does
    /// ([`ControlView::gates`]); each is returned.
    pub(super) fn walk<'t>(
        &mut self,
        nodes: impl IntoIterator<Item = Node<'t>>,
        source: &'s [u8],
        gate: &dyn Fn(Node<'t>) -> Option<Node<'t>>,
    ) -> Vec<Node<'t>> {
        use tree_sitter::StreamingIterator;
        let (query, caps) = ctl_query();
        let mut cursor = tree_sitter::QueryCursor::new();
        cursor.set_max_start_depth(Some(0));
        let mut gates = Vec::new();
        let mut work: Vec<Node<'t>> = nodes.into_iter().collect();
        while let Some(node) = work.pop() {
            if !self.seen.insert(node.id()) {
                continue;
            }
            if let Some(call) = gate(node) {
                self.gates.push(super::node_to_span(call));
                gates.push(call);
            }
            let mut it = cursor.matches(query, node, source);
            while let Some(m) = it.next() {
                for c in m.captures.iter() {
                    // A bare block runs its statements where it stands, with
                    // no arm between them and the code around it.
                    if matches!(caps[c.index as usize], CtlCap::Block | CtlCap::BlockNext) {
                        work.extend(statements_of(c.node));
                        continue;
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

/// How far [`arm_around`] climbs: to the enclosing sub (or file), or only
/// to the enclosing block. A fact that lands on the block's own scope asks
/// `Block`: inside the block, the block has, by construction, run.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ArmBound {
    Sub,
    Block,
}

/// The arm the document declares, between `node` and `bound`, that holds
/// `node`: the innermost construct around it whose `@ctl` arm captures
/// lie on the climb. `None` = `node` runs whenever its bound does. Each
/// ancestor is tried as a match's root only, so the cost is the climb's,
/// not the file's. Scope-crossing conditionality (a write inside a closure
/// relative to an outer variable's scope) is the caller's check.
pub(super) fn arm_around<'t>(syn: &crate::cst::SyntaxForest<'t>, source: &[u8], node: Node<'t>, bound: ArmBound) -> Option<Node<'t>> {
    find_arm_around(syn, source, node, bound, |_| true)
}

/// The innermost arm around `node`, up to `bound`, that `pick` takes: the
/// climb of [`arm_around`] past every arm `pick` refuses.
pub(super) fn find_arm_around<'t>(
    syn: &crate::cst::SyntaxForest<'t>,
    source: &[u8],
    node: Node<'t>,
    bound: ArmBound,
    mut pick: impl FnMut(Node<'t>) -> bool,
) -> Option<Node<'t>> {
    use tree_sitter::StreamingIterator;
    let (query, caps) = ctl_query();
    let mut cursor = tree_sitter::QueryCursor::new();
    cursor.set_max_start_depth(Some(0));
    // The climb so far: an arm lies on it when it is one of these nodes.
    let mut path = std::collections::HashSet::from([node.id()]);
    // A construct that is its own arm (a bare block) holds itself.
    let mut it = cursor.matches(query, node, source);
    while let Some(m) = it.next() {
        let own = m.captures.iter().find(|c| caps[c.index as usize].is_arm() && c.node.id() == node.id());
        if let Some(c) = own.filter(|c| pick(c.node)) {
            return Some(c.node);
        }
    }
    for p in syn.ancestors(node) {
        let kind: Kind = p.kind_of();
        if crate::cst::is_callable_boundary(kind) || kind == Kind::SourceFile || (bound == ArmBound::Block && kind == Kind::Block) {
            return None;
        }
        let mut it = cursor.matches(query, p, source);
        while let Some(m) = it.next() {
            // The climb skips a redundant paren, so the arm is its value.
            let mut arms = m.captures.iter().filter(|c| caps[c.index as usize].is_arm()).map(|c| crate::cst::ungrouped(c.node));
            if let Some(arm) = arms.find(|a| path.contains(&a.id()) || a.id() == p.id()) {
                if pick(arm) {
                    return Some(arm);
                }
            }
        }
        path.insert(p.id());
    }
    None
}

/// Where control goes on once `node` has run: the end of the innermost
/// head on the climb that its construct runs ahead of every arm it holds (a
/// condition, a loop's list), or else of the statement around `node`. A
/// point inside that unit may run before `node` (a modifier's condition, an
/// assignment's right side, a loop's step), so only past it does every path
/// that goes on carry what `node` did. `None` inside nothing that runs in
/// order (a callable's boundary reached first).
// TODO(ctl-node-facts): mint the ctl roles once as a node fact (one query
// pass, with evaluation order inside expressions: `&&`/`||` left first, an
// assignment's right side before its target) and read them here and in
// `find_arm_around` instead of matching the query at every ancestor. Owner:
// the perf-recovery thread.
pub(super) fn runs_on_past<'t>(syn: &crate::cst::SyntaxForest<'t>, source: &[u8], node: Node<'t>) -> Option<tree_sitter::Point> {
    use tree_sitter::StreamingIterator;
    let (query, caps) = ctl_query();
    let mut cursor = tree_sitter::QueryCursor::new();
    cursor.set_max_start_depth(Some(0));
    let mut path = std::collections::HashSet::from([node.id()]);
    for p in syn.ancestors(node) {
        let kind: Kind = p.kind_of();
        if crate::cst::is_callable_boundary(kind) || kind == Kind::SourceFile || kind == Kind::Block {
            return None;
        }
        let mut head: Option<Node<'t>> = None;
        let mut first_arm: Option<tree_sitter::Point> = None;
        let mut it = cursor.matches(query, p, source);
        while let Some(m) = it.next() {
            for c in m.captures {
                let cap = caps[c.index as usize];
                let n = crate::cst::ungrouped(c.node);
                if matches!(cap, CtlCap::Cond | CtlCap::LoopList) && path.contains(&n.id()) {
                    head = Some(n);
                } else if cap.is_arm() {
                    first_arm = Some(first_arm.map_or(n.start_position(), |a| a.min(n.start_position())));
                }
            }
        }
        if let Some(head) = head {
            if first_arm.is_none_or(|a| a >= head.end_position()) {
                return Some(head.end_position());
            }
        }
        if syn.parent(p).is_none_or(|q| matches!(q.kind_of(), Kind::Block | Kind::SourceFile)) {
            return Some(p.end_position());
        }
        path.insert(p.id());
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
pub(super) fn arms_around<'t>(syn: &crate::cst::SyntaxForest<'t>, source: &[u8], node: Node<'t>) -> Vec<ArmAround> {
    use tree_sitter::StreamingIterator;
    let (query, caps) = ctl_query();
    let mut cursor = tree_sitter::QueryCursor::new();
    cursor.set_max_start_depth(Some(0));
    let mut path = std::collections::HashSet::from([node.id()]);
    let mut out: Vec<ArmAround> = Vec::new();
    for p in syn.ancestors(node) {
        let kind: Kind = p.kind_of();
        if crate::cst::is_callable_boundary(kind) || kind == Kind::SourceFile {
            break;
        }
        let mut it = cursor.matches(query, p, source);
        while let Some(m) = it.next() {
            for c in m.captures {
                let cap = caps[c.index as usize];
                let arm = crate::cst::ungrouped(c.node);
                if !cap.is_arm() || !path.contains(&arm.id()) {
                    continue;
                }
                let found = ArmAround { arm: crate::cst::node_to_span(arm), construct: crate::cst::node_to_span(p), exclusive: matches!(cap, CtlCap::Then | CtlCap::Else) };
                if !out.contains(&found) {
                    out.push(found);
                }
            }
        }
        path.insert(p.id());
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
pub(super) fn branch_chain<'t>(source: &[u8], stmt: Node<'t>) -> Vec<CondArm<'t>> {
    let mut out = Vec::new();
    let mut at = stmt;
    while let Some((cond, arms)) = branch_at(source, at) {
        let Some(&(enter, block)) = arms.first() else { break };
        out.push(CondArm { cond, block, enter });
        let Some(&(_, next)) = arms.get(1) else { break };
        if branch_at(source, next).is_none() {
            out.push(CondArm { cond: None, block: next, enter: true });
            break;
        }
        at = next;
    }
    out
}

/// The branch rooted at `node`: its condition, and each arm with whether
/// the condition holds there, in source order.
pub(super) fn branch_at<'t>(source: &[u8], node: Node<'t>) -> Option<(Option<Node<'t>>, Vec<(bool, Node<'t>)>)> {
    use tree_sitter::StreamingIterator;
    let (query, caps) = ctl_query();
    let mut cursor = tree_sitter::QueryCursor::new();
    cursor.set_max_start_depth(Some(0));
    let mut it = cursor.matches(query, node, source);
    let mut found = None;
    while let Some(m) = it.next() {
        if !m.captures.iter().any(|c| caps[c.index as usize] == CtlCap::Branch && c.node == node) {
            continue;
        }
        let (cond, arms) = found.get_or_insert_with(|| (None, Vec::new()));
        for c in m.captures {
            let value = crate::cst::ungrouped(c.node);
            match caps[c.index as usize] {
                CtlCap::Cond => *cond = cond.or(Some(value)),
                CtlCap::Then | CtlCap::Else => {
                    let holds = caps[c.index as usize] == CtlCap::Then;
                    if !arms.iter().any(|&(_, n): &(bool, Node<'t>)| n == value) {
                        arms.push((holds, value));
                    }
                }
                _ => {}
            }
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
