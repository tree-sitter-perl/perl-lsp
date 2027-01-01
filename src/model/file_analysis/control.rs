//! Control structure, as each language's document declares it
//! (`docs/adr/cfg-tier.md`): the constructs whose arms the join builder
//! joins, and the statements that leave. Built once per file by the
//! builder that read the document and dropped with it; nothing here is
//! stored on a `FileAnalysis`.

use super::Span;
use crate::model::witnesses::ValueTest;
use std::collections::{HashMap, HashSet};
use tree_sitter::Point;

/// What a construct does with its arms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlKind {
    /// Its arms are alternatives (`if`, `?:`, a short-circuit).
    Branch,
    /// It runs its body while its test holds; `once` when the body runs
    /// before the first test. A `map` callback catches no jump: one in it
    /// leaves the loop around.
    Loop { once: bool, catches: Catches },
    /// It runs its body once, testing nothing. A `break` aimed at it leaves
    /// it (a `switch`), a `continue` too for Perl's bare block; a `do`
    /// block catches no jump, an `eval`'s block only a `return`.
    Block { catches: Catches },
    /// It runs its body, and where the body unwinds, a handler; `quiet`
    /// when an unwinding body lands past it with no handler (Perl's `eval`).
    Try { quiet: bool },
}

/// The jumps that leave a construct when aimed at it; the rest pass
/// through to one around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Catches {
    Nothing,
    Break,
    /// A `break`, a `continue` and a `redo`.
    Both,
    Return,
}

impl Catches {
    fn catches(self, kind: LeaveKind) -> bool {
        match self {
            Catches::Nothing => false,
            Catches::Break => kind == LeaveKind::Break,
            Catches::Both => matches!(kind, LeaveKind::Break | LeaveKind::Continue | LeaveKind::Redo),
            Catches::Return => kind == LeaveKind::Return,
        }
    }
}

/// Where an arm runs relative to its construct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmRole {
    /// Where the condition holds (`true`) or fails (`false`).
    When(bool),
    /// Where the condition's value is unset (`A // B`): a condition that is
    /// set may still be false.
    Unset,
    /// A loop's body.
    Body,
    /// What a loop runs after each pass of its body.
    Step,
    /// What a try runs first.
    Tried,
    /// What a try runs where its body unwinds.
    Handler,
    /// What a try runs where its body completes, before what follows it
    /// (python's `try … else`).
    Settled,
    /// What a try runs past it on every path.
    Finally,
}

impl ArmRole {
    /// The way the condition went where the arm runs.
    fn went(self) -> Option<bool> {
        match self {
            ArmRole::When(holds) => Some(holds),
            ArmRole::Unset => Some(false),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arm {
    pub span: Span,
    pub role: ArmRole,
    /// Where its last statement ends: a construct ending there closes the
    /// arm even when the arm's own closer (a `}`) follows it.
    pub tail: Point,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Construct {
    pub span: Span,
    /// Where its value ends, as an [`Arm::tail`] reads it: the point an
    /// arm it closes ends at.
    pub tail: Point,
    pub kind: ControlKind,
    pub cond: Option<Span>,
    /// Where the test's value ends, as an [`Arm::tail`] reads it.
    pub cond_tail: Option<Point>,
    /// A loop whose body runs while its test fails (`until`).
    pub until: bool,
    /// What a loop iterates: it runs once before the first test, so a
    /// read in it sees the value entering the loop even where it is
    /// written after the loop's variable (`for my $k (keys %$h)`).
    pub iterates: Option<Span>,
    pub arms: Vec<Arm>,
    /// The name a jump can aim at it by, as a [`ControlView::labels`] index.
    pub label: Option<u32>,
}

/// A statement carrying a name a `goto` can land on it by, as a
/// [`ControlView::labels`] index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LabelledStatement {
    pub span: Span,
    pub label: u32,
}

/// Where a leaving statement sends control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LeaveKind {
    Return,
    Throw,
    Exit,
    Break,
    Continue,
    /// The body runs again from its start, no test and no step between
    /// (perl's `redo`). A block it runs again is a loop there.
    Redo,
    /// To the statement carrying the name it gives, in its own callable
    /// (`goto`); one that computes the name may land on any there.
    Jump,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Leave {
    pub span: Span,
    pub kind: LeaveKind,
    pub target: LeaveTarget,
}

/// Which construct a `break` or `continue` leaves, of those around it that
/// it can leave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LeaveTarget {
    /// The innermost.
    #[default]
    Nearest,
    /// The innermost carrying this name ([`ControlView::labels`]).
    Label(u32),
    /// The n-th, counting the innermost as one.
    Levels(u32),
}

/// One file's control structure: constructs in source order (an outer
/// construct before the ones inside it) and its leaving statements.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ControlView {
    pub constructs: Vec<Construct>,
    pub leaves: Vec<Leave>,
    /// The names constructs carry and jumps aim at, each once.
    pub labels: Vec<String>,
    /// The statements a `goto` can land on, by the name each carries.
    pub landings: Vec<LabelledStatement>,
    /// Statement-position calls whose callee may not come back: control
    /// reaches what follows one only if the call returns, which the effect
    /// lane decides at query time (`docs/adr/cfg-tier.md` §Effects).
    pub gates: Vec<Span>,
    /// The callables' bodies: how one ends is how a call to it ends. What
    /// sits in a body inside another is that body's, not the outer one's.
    pub bodies: Vec<CallableBody>,
    /// Every statement that returns from its callable, wherever it sits: one
    /// the view cannot place still says its callable may come back.
    pub returns: Vec<Span>,
    /// Where a tried arm may unwind (`@ctl.raise`): a write none of these
    /// follows inside the arm reaches no handler. Sorted by start; only
    /// those inside a try's arms are kept.
    pub raises: Vec<Span>,
    /// What the tests of its branches say of the values they read.
    pub tested: TestedPaths,
}

/// The paths of a file's branches that run only for some values of what
/// their test reads (`docs/adr/return-expr.md` §Tests).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TestedPaths {
    arms: HashMap<Span, Vec<ValueTest>>,
    /// Past a branch none of whose arms runs, by the branch.
    untaken: HashMap<Span, Vec<ValueTest>>,
}

impl TestedPaths {
    /// The paths of `constructs` that `tests` guard: each a branch's test
    /// going one way, and what it then says of the values it tests.
    pub fn of(constructs: &[Construct], tests: impl IntoIterator<Item = (Span, bool, Vec<ValueTest>)>) -> Self {
        let mut by_cond: HashMap<Span, Vec<&Construct>> = HashMap::new();
        for c in constructs.iter().filter(|c| c.kind == ControlKind::Branch) {
            if let Some(cond) = c.cond {
                by_cond.entry(cond).or_default().push(c);
            }
        }
        let mut out = TestedPaths::default();
        for (cond, holds, tests) in tests {
            for c in by_cond.get(&cond).into_iter().flatten() {
                let taken: Vec<Span> = c.arms.iter().filter(|a| a.role == ArmRole::When(holds)).map(|a| a.span).collect();
                let add = |under: &mut Vec<ValueTest>| under.extend(tests.iter().filter(|t| !under.contains(t)).cloned().collect::<Vec<_>>());
                if taken.is_empty() {
                    add(out.untaken.entry(c.span).or_default());
                }
                taken.into_iter().for_each(|a| add(out.arms.entry(a).or_default()));
            }
        }
        out
    }

    /// What its own test leaves the values the arm at `arm` runs under.
    fn of_arm(&self, arm: Span) -> &[ValueTest] {
        self.arms.get(&arm).map_or(&[], Vec::as_slice)
    }

    /// Each path that is tested by where it is, its tests moved by `test`.
    #[cfg(feature = "pack-langs")]
    pub fn remap(&mut self, span: impl Fn(Span) -> Span, mut test: impl FnMut(&mut crate::model::witnesses::WitnessAttachment)) {
        for paths in [&mut self.arms, &mut self.untaken] {
            *paths = std::mem::take(paths)
                .into_iter()
                .map(|(at, mut tests)| {
                    tests.iter_mut().for_each(|(of, _)| test(of));
                    (span(at), tests)
                })
                .collect();
        }
    }

    /// The tests `path` runs under.
    pub(super) fn on(&self, path: &JoinArm) -> Vec<ValueTest> {
        let arm = path.arm.and_then(|a| self.arms.get(&a));
        let untaken = path.untaken.and_then(|u| self.untaken.get(&u.of));
        arm.into_iter().chain(untaken).flatten().cloned().collect()
    }
}

/// The tests each arm of a chain runs under: its own and, as one, those that
/// failed before it, each named by its outcome, so N arms state N tests.
pub struct TestedChains<'v> {
    view: &'v ControlView,
    /// By an arm's span, its construct.
    of_arm: HashMap<Span, usize>,
    /// Per construct, what reaching it took of the tests before it.
    before: Vec<Vec<ValueTest>>,
    /// The outcomes `before` names, each with its tests: it has a value where
    /// they let it come about (`WitnessAttachment::Outcome`).
    pub outcomes: Vec<(Span, bool, Vec<ValueTest>)>,
}

impl<'v> TestedChains<'v> {
    pub fn of(view: &'v ControlView) -> Self {
        use crate::model::witnesses::{Holds, WitnessAttachment};
        let at: HashMap<Span, usize> = view.constructs.iter().enumerate().rev().map(|(i, c)| (c.span, i)).collect();
        let mut chains = TestedChains { view, of_arm: HashMap::new(), before: vec![Vec::new(); view.constructs.len()], outcomes: Vec::new() };
        // The view lists an outer construct first.
        for (i, c) in view.constructs.iter().enumerate().filter(|(_, c)| c.kind == ControlKind::Branch) {
            for (a, holds) in c.arms.iter().filter_map(|a| Some((a, a.role.went()?))) {
                chains.of_arm.insert(a.span, i);
                let Some(&next) = at.get(&a.span).filter(|&&next| next > i) else { continue };
                let tests = view.tested.of_arm(a.span);
                chains.before[next] = match c.cond.filter(|_| !tests.is_empty()) {
                    None => chains.before[i].clone(),
                    Some(cond) => {
                        chains.outcomes.push((cond, holds, [tests, &chains.before[i]].concat()));
                        vec![(WitnessAttachment::Outcome { cond, holds }, Holds::Length(super::Lengths::AtLeast(0)))]
                    }
                };
            }
        }
        chains
    }

    /// The tests the arm at `arm` runs under.
    pub fn on(&self, arm: Span) -> Vec<ValueTest> {
        self.of_arm.get(&arm).map_or(Vec::new(), |&i| [self.view.tested.of_arm(arm), &self.before[i]].concat())
    }
}

/// The code a file's branches let run only where a test came out one way:
/// each tested arm, and, past a branch that leaves on one side, the rest of
/// the block it stands in.
pub struct TestedRegions {
    at: Nest,
    /// By span: the test, how it came out, and what that needs of the values.
    outcomes: Vec<Vec<Outcome>>,
}

/// One outcome of a branch's test.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub cond: Span,
    pub holds: bool,
    pub tests: Vec<ValueTest>,
}

impl TestedRegions {
    /// Those of `view`. `bounds`: per branch, the end of the block it stands
    /// in.
    pub fn of(view: &ControlView, bounds: &HashMap<Span, Point>) -> Self {
        let tested = &view.tested;
        let arms = Nest::of(view.constructs.iter().flat_map(|c| c.arms.iter().map(|a| a.span)).collect());
        // The point the last statement of each arm that leaves ends at.
        let left = |l: Span| arms.holding(l).next().map(|a| (arms.spans[a], l.end));
        let left: HashSet<(Span, Point)> = view.leaves.iter().map(|l| l.span).chain(view.returns.iter().copied()).filter_map(left).collect();
        let mut ends: HashMap<Span, Point> = HashMap::new();
        let mut found: Vec<(Span, Outcome)> = Vec::new();
        for c in view.constructs.iter().filter(|c| c.kind == ControlKind::Branch) {
            let Some(cond) = c.cond else { continue };
            for (a, holds) in c.arms.iter().filter_map(|a| Some((a, a.role.went()?))) {
                if let tests @ [_, ..] = tested.of_arm(a.span) {
                    found.push((a.span, Outcome { cond, holds, tests: tests.to_vec() }));
                }
            }
            let gone: Vec<bool> = c.arms.iter().filter(|a| left.contains(&(a.span, a.tail))).filter_map(|a| a.role.went()).collect();
            let ([gone], Some(end)) = (&gone[..], ends.get(&c.span).or(bounds.get(&c.span)).copied()) else { continue };
            let on = c.arms.iter().find(|a| a.role.went() == Some(!gone));
            // The rest of a chain leaves past the same end.
            on.into_iter().for_each(|a| _ = ends.insert(a.span, end));
            let tests = match on {
                Some(a) => tested.of_arm(a.span),
                None => tested.untaken.get(&c.span).map_or(&[][..], Vec::as_slice),
            };
            if !tests.is_empty() && c.span.end < end {
                found.push((Span { start: c.span.end, end }, Outcome { cond, holds: !gone, tests: tests.to_vec() }));
            }
        }
        let at = Nest::of(found.iter().map(|(s, _)| *s).collect());
        let mut outcomes = vec![Vec::new(); at.spans.len()];
        for (span, outcome) in found {
            if let Ok(i) = at.spans.binary_search_by_key(&(span.start, std::cmp::Reverse(span.end)), |s| (s.start, std::cmp::Reverse(s.end))) {
                outcomes[i].push(outcome);
            }
        }
        TestedRegions { at, outcomes }
    }

    /// The outcomes `span`, in `body`, runs under, innermost first.
    pub fn around(&self, span: Span, body: Span) -> impl Iterator<Item = &Outcome> {
        self.at.holding(span).take_while(move |&i| contains(body, self.at.spans[i])).flat_map(|i| self.outcomes[i].iter().rev())
    }
}

/// A callable's body as the view holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallableBody {
    pub span: Span,
    /// The first point inside it, past the brace that opens it. The span's
    /// start may be where the callable is made: a block a prototype reads as
    /// a sub has no `sub` written ahead of its brace.
    pub opens: Point,
    /// Whether the parser read it whole; one it could not states nothing.
    pub readable: bool,
    /// Whether the callable exists from before its text runs (a Perl named
    /// sub), so it can be called anywhere its variables are bound.
    pub hoisted: bool,
    /// Where the callable is made, when that runs before code written ahead
    /// of it: one made in a statement modifier's condition is made before
    /// the statement runs.
    pub made_before: Option<Point>,
}

impl ControlView {
    /// The innermost arm holding `span` that lies inside `within`, the
    /// region whose own run the answer is relative to (a callable's body,
    /// a block). `None`: `span` runs whenever `within` does.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn arm_around(&self, span: Span, within: Span) -> Option<&Arm> {
        self.constructs
            .iter()
            .flat_map(|c| c.arms.iter())
            .filter(|a| contains(within, a.span) && contains(a.span, span))
            // Arms never overlap partly, so those holding `span` nest: the
            // innermost starts last and, on a tie, ends first.
            .max_by_key(|a| (a.span.start.row, a.span.start.column, std::cmp::Reverse((a.span.end.row, a.span.end.column))))
    }
}

/// Where a construct is entered, as its arms see it: past its test when
/// the test runs first, else just before its start. Its start is already
/// inside an arm spelled first (`$x = {} if ref($x) eq 'ARRAY'`), where
/// that arm's own facts hold, and a path that runs no arm never saw them.
fn entry_point(c: &Construct) -> Point {
    match c.cond {
        Some(cond) if c.arms.iter().all(|a| cond.end <= a.span.start) => cond.end,
        _ => before(c.span.start),
    }
}

/// Whether something is spelled between the test of `c` and an arm it sends
/// control to, or the arm ahead of the test (`STMT if A`, `STMT while A`, the
/// body of a C-style `for`): what the test wrote is then not the latest thing
/// the arm finds above it.
fn runs_out_of_order(c: &Construct) -> bool {
    let Some(cond) = c.cond else { return false };
    match c.kind {
        ControlKind::Branch => !c.arms.is_empty() && c.arms.iter().all(|a| a.span.end <= cond.start),
        ControlKind::Loop { once: false, .. } => c.arms.iter().find(|a| a.role == ArmRole::Body).is_some_and(|body| {
            body.span.end <= cond.start || c.arms.iter().any(|a| a.role == ArmRole::Step && cond.end <= a.span.start && a.span.end <= body.span.start)
        }),
        _ => false,
    }
}

/// Per span, sorted outer before inner, the nearest one holding it. The
/// spans nest (one holds another or they are apart), so the open ones form
/// a stack.
fn nearest_around(spans: impl Iterator<Item = Span>) -> Vec<Option<usize>> {
    let mut around = Vec::new();
    let mut open: Vec<(usize, Span)> = Vec::new();
    for (i, s) in spans.enumerate() {
        while open.last().is_some_and(|&(_, o)| !contains(o, s)) {
            open.pop();
        }
        around.push(open.last().map(|&(o, _)| o));
        open.push((i, s));
    }
    around
}

fn contains(outer: Span, inner: Span) -> bool {
    let start = |s: Span| (s.start.row, s.start.column);
    let end = |s: Span| (s.end.row, s.end.column);
    start(outer) <= start(inner) && end(inner) <= end(outer)
}

/// What each leave of `view` aims at ([`Aim`]). Constructs nest, so the
/// ones open around a leave form a stack, swept once in source order.
///
/// A `return` in a callable's body is that callable's own: it aims at no
/// construct outside the body.
fn aims(view: &ControlView, bodies: &Bodies) -> Vec<Aim> {
    let mut aims = vec![Aim::Out; view.leaves.len()];
    // A name is its callable's own, so another's is never landed on.
    let mut named: HashMap<(Option<usize>, u32), usize> = HashMap::new();
    for (i, l) in view.landings.iter().enumerate() {
        named.entry((bodies.holding(l.span), l.label)).or_insert(i);
    }
    for (aim, l) in aims.iter_mut().zip(&view.leaves).filter(|(_, l)| l.kind == LeaveKind::Jump) {
        if let LeaveTarget::Label(name) = l.target {
            *aim = named.get(&(bodies.holding(l.span), name)).map_or(Aim::Out, |&i| Aim::Statement(i));
        }
    }
    let returned_to = view.constructs.iter().any(|c| c.kind == ControlKind::Block { catches: Catches::Return });
    let mut order: Vec<usize> = (0..view.leaves.len())
        .filter(|&i| match view.leaves[i].kind {
            LeaveKind::Break | LeaveKind::Continue | LeaveKind::Redo => true,
            LeaveKind::Return => returned_to,
            LeaveKind::Throw | LeaveKind::Exit | LeaveKind::Jump => false,
        })
        .collect();
    if order.is_empty() {
        return aims;
    }
    order.sort_by_key(|&i| view.leaves[i].span.start);
    // A construct by its index, or `None` for a callable's body.
    let mut around: Vec<(Span, Option<usize>)> = (0..view.constructs.len())
        .filter(|&k| !matches!(view.constructs[k].kind, ControlKind::Branch))
        .map(|k| (view.constructs[k].span, Some(k)))
        .collect();
    if returned_to {
        around.extend(view.bodies.iter().map(|b| (b.span, None)));
    }
    around.sort_by_key(|(s, _)| (s.start, std::cmp::Reverse(s.end)));
    let mut open: Vec<(Span, Option<usize>)> = Vec::new();
    let mut next = around.into_iter().peekable();
    for i in order {
        let l = view.leaves[i];
        while let Some(k) = next.next_if(|k| k.0.start <= l.span.start) {
            while open.last().is_some_and(|o| !contains(o.0, k.0)) {
                open.pop();
            }
            open.push(k);
        }
        while open.last().is_some_and(|o| !contains(o.0, l.span)) {
            open.pop();
        }
        let leaves = |k: &usize| match view.constructs[*k].kind {
            ControlKind::Loop { catches, .. } | ControlKind::Block { catches } => catches.catches(l.kind),
            ControlKind::Branch | ControlKind::Try { .. } => false,
        };
        let mut around = open
            .iter()
            .rev()
            .take_while(|(_, k)| k.is_some() || l.kind != LeaveKind::Return)
            .filter_map(|&(_, k)| k)
            .filter(leaves);
        let found = match l.target {
            LeaveTarget::Nearest => around.next(),
            LeaveTarget::Label(name) => around.find(|&k| view.constructs[k].label == Some(name)),
            LeaveTarget::Levels(n) => around.nth((n as usize).saturating_sub(1)),
        };
        aims[i] = match (found, l.target) {
            (Some(k), _) if matches!(view.constructs[k].kind, ControlKind::Loop { .. }) => Aim::Loop(k),
            (Some(k), _) if matches!(view.constructs[k].kind, ControlKind::Block { .. }) => Aim::Block(k),
            (Some(_), _) | (None, LeaveTarget::Label(_) | LeaveTarget::Levels(_)) => Aim::Through,
            (None, LeaveTarget::Nearest) => Aim::Out,
        };
    }
    aims
}

/// The point just before `p`, where a read sees nothing landing at `p`.
fn before(p: Point) -> Point {
    match p.column {
        0 => Point { row: p.row.saturating_sub(1), column: usize::MAX },
        c => Point { row: p.row, column: c - 1 },
    }
}

/// The place as it stands at `at`, on a path no test decides.
fn at_point(at: Point) -> Span {
    Span { start: at, end: at }
}

fn read(at: Point) -> JoinArm {
    JoinArm { at, arm: None, untaken: None, from: None, gates: Vec::new(), mute: false, jumps: None, carried: None }
}

/// `arms` as a join lays them.
fn in_order(arms: &mut Vec<JoinArm>) {
    arms.sort_by_key(|a| (a.at, a.arm.map(|s| (s.start, s.end)), a.untaken.map(|u| (u.tested, u.of.start, u.of.end))));
    arms.dedup();
}

/// A loop's arms, by index into its construct's, and where its head lands.
struct LoopParts {
    ix: usize,
    body: usize,
    step: Option<usize>,
    other: Option<usize>,
    once: bool,
    heads: Vec<Point>,
}

/// Just past `span`: where a join past a construct lands, so a read at
/// the construct's own end (its last arm's) never meets the join it feeds.
pub(crate) fn past(span: Span) -> Point {
    Point { row: span.end.row, column: span.end.column + 1 }
}

/// Where the join past `c` lands. A construct its own closer ends (`do { … }`)
/// has every arm's end inside it, so its join lands at its end: a store the
/// construct is the value of lands there too, and runs after it
/// (`docs/adr/flow-narrowing.md` §Evaluation order). One an arm ends with it
/// (`$a || $b`) lands past it, clear of that arm's read.
fn landing(c: &Construct) -> Point {
    if c.arms.iter().map(|a| a.tail).chain(c.cond_tail).all(|t| t < c.span.end) {
        c.span.end
    } else {
        past(c.span)
    }
}

/// One join a branch mints for a place: past the construct (`After`)
/// or the value entering it (`ArmStart`), landing at each of `lands`, fed by
/// each of `arms`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchJoin {
    pub role: crate::model::witnesses::JoinRole,
    pub of: Span,
    pub lands: Vec<Point>,
    /// Where it stops holding, for one that holds over an arm alone: an arm
    /// spelled ahead of its test (`STMT if A && B`) holds what the test
    /// left, which the test, written after it, never reads, and a C-style
    /// `for`'s step holds what a pass left, not its body. `None`: until
    /// something later says otherwise.
    pub until: Option<Point>,
    pub arms: Vec<JoinArm>,
}

/// One path into a join: the place as it stands at `at`, or, where no arm
/// runs because a test went one way (`untaken`), what that test proves of
/// the place, when it proves anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinArm {
    pub at: Point,
    /// The arm whose end this is, on a path an arm runs.
    pub arm: Option<Span>,
    pub untaken: Option<Untaken>,
    /// The ways out of a construct this path is any of. A path names them
    /// and never lists them, so they are laid once however deep the
    /// construct is nested and however long its chain of tests.
    pub from: Option<Ways>,
    /// What on the path control must come back from to reach `at`
    /// ([`ControlView::gates`]).
    pub gates: Vec<Gate>,
    /// In a test's region: the path proves nothing of the place once its
    /// gates come back, so where it runs the region answers nothing.
    pub mute: bool,
    /// The jumps this path is any of, `at` the first of them
    /// ([`Jumps`]).
    pub jumps: Option<Jumps>,
    /// The path is any jump to a labelled statement of a callable, named by
    /// where its first one starts ([`JoinPlan::landing_joins`]).
    pub carried: Option<Point>,
}

/// Jumps of one kind to one place, by their place in the plan: a loop's
/// `next`s, a block's `last`s. Every join of the place they land names all of
/// them as one path; the few the place reads differently at are told apart
/// once, when the joins are laid ([`super::Laid`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Jumps {
    of: usize,
    from: usize,
}

/// What control must come back from on a path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Gate {
    /// A call.
    Call(Span),
    /// Any one of some ways out, for a path that is all of them at once.
    Way(super::WayPart),
}

impl Gate {
    fn attachment(self) -> crate::model::witnesses::WitnessAttachment {
        use crate::model::witnesses::WitnessAttachment;
        match self {
            Gate::Call(s) => WitnessAttachment::Expr(s),
            Gate::Way(part) => WitnessAttachment::ComesOut(part),
        }
    }
}

/// Ways out of a construct, by its index in the view, that a path names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ways {
    /// Every one.
    Past(usize),
    /// Those on which no arm runs: the ways its test goes past them.
    Unrun(usize),
}

impl Ways {
    fn construct(self) -> usize {
        match self {
            Ways::Past(k) | Ways::Unrun(k) => k,
        }
    }

    fn role(self) -> crate::model::witnesses::JoinRole {
        use crate::model::witnesses::JoinRole;
        match self {
            Ways::Past(_) => JoinRole::Shared,
            Ways::Unrun(_) => JoinRole::Unrun,
        }
    }
}

/// The path through a construct on which no arm runs: the construct, and
/// where its test leaves control, the site of what the test proves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Untaken {
    pub of: Span,
    pub tested: Point,
}

/// Which code of a file a write in it reaches: past an arm of a branch, not
/// the branch's other arms, unless a loop or a second call runs the branch
/// again.
#[derive(Default)]
pub struct Paths(super::Nested<Path>);

enum Path {
    /// An arm, and what else its branch may run in place of it.
    Arm(Span, Span),
    /// Code that may run more than once: a loop.
    Loop(Span),
    /// And a callable's body.
    Body(Span),
}

impl super::nested::Region for Path {
    fn span(&self) -> Span {
        match self {
            Path::Arm(over, _) | Path::Loop(over) | Path::Body(over) => *over,
        }
    }
}

impl Paths {
    /// As the control document reads them.
    pub fn of(view: &ControlView) -> Self {
        let of_kind = |branch: bool| view.constructs.iter().filter(move |c| (c.kind == ControlKind::Branch) == branch);
        let branches = of_kind(true).map(|c| {
            let mut arms: Vec<Span> = c.arms.iter().map(|a| a.span).collect();
            arms.sort_by_key(|a| a.start);
            arms
        });
        let loops = of_kind(false).filter(|c| matches!(c.kind, ControlKind::Loop { .. })).map(|c| c.span);
        Self::new(branches, loops, view.bodies.iter().map(|b| b.span))
    }

    pub fn new(branches: impl IntoIterator<Item = Vec<Span>>, loops: impl IntoIterator<Item = Span>, bodies: impl IntoIterator<Item = Span>) -> Self {
        let mut paths = Vec::new();
        for arms in branches {
            for (i, &arm) in arms.iter().enumerate() {
                paths.extend(arms[i + 1..].iter().map(|&other| Path::Arm(arm, other)));
            }
        }
        paths.extend(loops.into_iter().map(Path::Loop));
        paths.extend(bodies.into_iter().map(Path::Body));
        Paths(paths.into())
    }

    /// The parts of `region` written after the write at `at` that no path
    /// through it runs past the write.
    pub(super) fn around_write(&self, at: Point, region: Span) -> Vec<Span> {
        use super::nested::Region;
        let mut out = Vec::new();
        for path in self.0.around(at) {
            match *path {
                _ if !contains(region, path.span()) => break,
                Path::Arm(_, other) if contains(region, other) => out.push(other),
                Path::Arm(..) => {}
                Path::Loop(_) | Path::Body(_) => out.clear(),
            }
        }
        out
    }

    /// Where what held at the start of `region` first meets the write at
    /// `at`. A write in a loop reaches the loop's next pass: a variable's
    /// loops join what reaches them (`joined`), and for a part of one, which
    /// nothing joins there, that is where the outermost loop in the region
    /// starts.
    pub fn reached(&self, joined: bool, at: Point, region: Span) -> Point {
        use super::nested::Region;
        if joined {
            return at;
        }
        let within = self.0.around(at).take_while(|p| contains(region, p.span()));
        within.filter(|p| matches!(p, Path::Loop(_))).last().map_or(at, |p| p.span().start)
    }
}

/// A [`ControlView`] indexed for minting joins: which arm holds a point,
/// and which branch ends where an arm does.
pub struct JoinPlan<'v> {
    view: &'v ControlView,
    /// Every arm as `(construct, arm)`, outer before inner, with the
    /// nearest arm around it.
    arms: Vec<(usize, usize)>,
    around: Vec<Option<usize>>,
    /// Every construct with a test, by where the test starts, outer before
    /// inner, with the nearest test around it.
    tests: Vec<usize>,
    tests_around: Vec<Option<usize>>,
    /// Per power of two and test in `tests`: the test that many out.
    tests_outward: Vec<Vec<Option<usize>>>,
    /// Per test in `tests`.
    links: Vec<Link>,
    /// Per arm in `arms`: control never comes out of its end.
    leaves: Vec<bool>,
    /// Per arm in `arms`: a block's body that a jump out of the block ends,
    /// so control comes out of the block, but never at the body's end.
    jumps_off: Vec<bool>,
    /// Per construct: control never comes out of it.
    gone: Vec<bool>,
    /// Per arm in `arms`: the gates it holds with no arm between them.
    gates: Vec<Vec<Span>>,
    /// Each construct's index, by its address.
    index: HashMap<*const Construct, usize>,
    /// Constructs by their span.
    at_span: HashMap<Span, Vec<usize>>,
    /// Branches and loops by where they end, outermost first, for an arm one
    /// closes.
    ends: HashMap<Point, Vec<usize>>,
    arm_spans: HashSet<Span>,
    /// Per construct, whether a path through it is one control never comes
    /// out of, and whether one is or may be (past a gate).
    drops: std::cell::OnceCell<Vec<Drops>>,
    /// Per leave in the view: for a `break` or `continue`, whether it
    /// lands somewhere the view models, and the loop it leaves.
    aims: Vec<Aim>,
    /// Where the jumps of each kind to each place in the view leave from, in
    /// text order, and which of them those of a kind to a place are.
    jumps: Vec<Vec<Point>>,
    jumps_to: HashMap<(Aim, LeaveKind), usize>,
    tree: std::cell::OnceCell<super::ways::WayTree>,
    /// The arms a path was gated by all the calls of ([`Self::past_calls`]).
    passed: std::cell::RefCell<std::collections::BTreeSet<usize>>,
    /// Per construct: the arm of a branch it is the end of.
    ends_arm: Vec<Option<(usize, usize)>>,
    /// Per arm in `arms`: a write in it is joined nowhere by its own
    /// construct unless something before its arm speaks of the place: a branch
    /// ending the arm around it with no arm to come.
    joins_none: Vec<bool>,
    /// Per power of two and arm in `arms`: the arm that many out.
    outward: Vec<Vec<Option<usize>>>,
    /// Per arm in `arms`: itself, or the nearest one around it that joins
    /// what is written in it.
    joining: Vec<Option<usize>>,
    /// The leaves aimed at a block, by where they start.
    out_of_blocks: Vec<usize>,
    /// The blocks a leave is aimed at, each with where the first such leave
    /// starts.
    left_blocks: Nest,
    first_out: Vec<Point>,
    /// Where each statement a `goto` may land on starts, in text order.
    landed: Vec<Point>,
    /// The same, by the callable they are in.
    labels: HashMap<Option<usize>, Vec<Label>>,
    /// The jumps that leave a try with a `finally`, by where they go: each
    /// lands as the outermost such try's `finally` left the place.
    crossed: Crossed,
    bodies: Bodies,
}

/// The callables' bodies, outer before inner, each with the nearest around
/// it and what the view holds in it and in no body inside it, by index into
/// the view's own lists.
struct Bodies {
    at: Nest,
    own: Vec<InBody>,
}

/// A labelled statement a jump may land on.
struct Label {
    span: Span,
    /// The next one starts in the same arm, and nothing leaves between the
    /// two but by a jump to a label: a place nothing touches there is read
    /// only past the next one.
    passes: bool,
}

/// The jumps that run a `finally` on their way.
#[derive(Default)]
struct Crossed {
    /// Per place and kind of jump: the tries whose `finally` runs last.
    out_of: HashMap<(Aim, LeaveKind), Vec<usize>>,
    /// Per try: where a jump runs into its `finally` from: the jump, or the
    /// try inside it whose `finally` ran before.
    into: HashMap<usize, Vec<Entered>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entered {
    Jump(Point),
    Past(usize),
}

/// Spans that nest, outer before inner, each with the nearest around it.
struct Nest {
    spans: Vec<Span>,
    around: Vec<Option<usize>>,
}

impl Crossed {
    /// Runs `l`, aimed at `aim`, through the `finally` of each try of
    /// `finals` it leaves, and names the last; `None` where it leaves none.
    /// A `return` runs those of its own callable, and lands nowhere the view
    /// reads a place.
    fn leave(&mut self, view: &ControlView, bodies: &Bodies, finals: &[(usize, Span)], l: &Leave, aim: Aim) -> Option<usize> {
        let stays = match aim {
            Aim::Loop(k) | Aim::Block(k) => Some(view.constructs[k].span),
            Aim::Statement(i) => Some(view.landings[i].span),
            Aim::Out if matches!(l.kind, LeaveKind::Return | LeaveKind::Jump) => None,
            Aim::Out | Aim::Label(_) | Aim::Through => return None,
        };
        let own = bodies.holding(l.span);
        // One around where the jump lands is not left, and one whose
        // `finally` holds the jump has run its body already.
        let left = |&(k, span): &(usize, Span)| {
            contains(span, l.span)
                && stays.is_none_or(|stays| !contains(span, stays))
                && bodies.holding(span) == own
                && !view.constructs[k].arms.iter().any(|a| a.role == ArmRole::Finally && contains(a.span, l.span))
        };
        // The view lists an outer construct first.
        let mut from = Entered::Jump(l.span.end);
        let mut last = None;
        for &(k, _) in finals.iter().rev().filter(|f| left(f)) {
            let into = self.into.entry(k).or_default();
            if !into.contains(&from) {
                into.push(from);
            }
            (from, last) = (Entered::Past(k), Some(k));
        }
        last.filter(|_| stays.is_some())
    }
}

impl Nest {
    fn of(mut spans: Vec<Span>) -> Self {
        spans.sort_by_key(|s| (s.start, std::cmp::Reverse(s.end)));
        spans.dedup();
        let around = nearest_around(spans.iter().copied());
        Nest { spans, around }
    }

    /// The spans holding `s`, innermost first.
    fn holding(&self, s: Span) -> impl Iterator<Item = usize> + '_ {
        let last = self.spans.partition_point(|b| b.start <= s.start).checked_sub(1);
        std::iter::successors(last, |&i| self.around[i]).filter(move |&i| contains(self.spans[i], s))
    }
}

#[derive(Default, Clone)]
struct InBody {
    leaves: Vec<usize>,
    constructs: Vec<usize>,
    gates: Vec<Span>,
    returns: Vec<Span>,
}

impl Bodies {
    fn of(view: &ControlView) -> Self {
        let at = Nest::of(view.bodies.iter().map(|b| b.span).collect());
        let own = vec![InBody::default(); at.spans.len()];
        let mut bodies = Bodies { at, own };
        let mut put = |s: Span, into: &mut dyn FnMut(&mut InBody)| {
            if let Some(b) = bodies.holding(s) {
                into(&mut bodies.own[b]);
            }
        };
        view.leaves.iter().enumerate().for_each(|(i, l)| put(l.span, &mut |b| b.leaves.push(i)));
        view.constructs.iter().enumerate().for_each(|(i, c)| put(c.span, &mut |b| b.constructs.push(i)));
        view.gates.iter().for_each(|&g| put(g, &mut |b| b.gates.push(g)));
        view.returns.iter().for_each(|&r| put(r, &mut |b| b.returns.push(r)));
        bodies
    }

    /// The innermost body holding `s`.
    fn holding(&self, s: Span) -> Option<usize> {
        self.at.holding(s).next()
    }

    /// What the view holds in the body at `span` itself.
    fn own(&self, span: Span) -> Option<&InBody> {
        self.holding(span).filter(|&i| self.at.spans[i] == span).map(|i| &self.own[i])
    }
}

/// Whether some path through a construct never comes out of it: leaving for
/// good, or past a gate that may not come back.
#[derive(Debug, Clone, Copy, Default)]
struct Drops {
    leaves: bool,
    gated: bool,
}

/// A test as a link of a chain of operands (`A && B || C`).
#[derive(Debug, Clone, Copy, Default)]
struct Link {
    /// Its test is wholly a branch of one operand, and nothing is read past
    /// it but by what it is the test of.
    follows: bool,
    /// The test around it follows it.
    next: bool,
    /// The first one out that runs its operand where the test goes the other
    /// way, and the first that does not follow; either may be the same one.
    turns: Option<usize>,
    ends: Option<usize>,
    /// Where the chain's last operand ends.
    last: Point,
}

/// The tables that find an ancestor by powers of two: per power and item,
/// the item that many out, for `around` naming the nearest.
fn doubled(around: &[Option<usize>]) -> Vec<Vec<Option<usize>>> {
    let mut out = around.to_vec();
    let mut all = Vec::new();
    while out.iter().any(Option::is_some) {
        let twice = out.iter().map(|o| o.and_then(|o| out[o])).collect();
        all.push(std::mem::replace(&mut out, twice));
    }
    all
}

/// Where a `break` or `continue` sends control, as the view sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Aim {
    /// Out of the arms around it, to somewhere they do not reach (a
    /// `return`, or a jump with no construct to leave in the view).
    Out,
    /// Out of loop `k`'s body: past it (`break`) or to its next test.
    Loop(usize),
    /// Past block `k` (a bare block, a `switch`): what follows it runs, so
    /// nothing inside `k` leaves the arm around it.
    Block(usize),
    /// To labelled statement `i` ([`ControlView::landings`]).
    Statement(usize),
    /// To some labelled statement of the callable at this index.
    Label(Option<usize>),
    /// Past a name or a count that names no construct around it: modelled
    /// as falling through, so no arm around it is said to leave.
    Through,
}

impl<'v> JoinPlan<'v> {
    pub fn view(&self) -> &'v ControlView {
        self.view
    }

    pub fn new(view: &'v ControlView) -> Self {
        let span = |&(c, a): &(usize, usize)| view.constructs[c].arms[a].span;
        let mut arms: Vec<(usize, usize)> =
            view.constructs.iter().enumerate().flat_map(|(c, k)| (0..k.arms.len()).map(move |a| (c, a))).collect();
        arms.sort_by_key(|k| {
            let s = span(k);
            (s.start, std::cmp::Reverse(s.end))
        });
        let around = nearest_around(arms.iter().map(span));
        let mut tested: Vec<(usize, Span)> = view.constructs.iter().enumerate().filter_map(|(i, c)| Some((i, c.cond?))).collect();
        tested.sort_by_key(|&(_, s)| (s.start, std::cmp::Reverse(s.end)));
        let tests_around = nearest_around(tested.iter().map(|&(_, s)| s));
        let tests = tested.into_iter().map(|(i, _)| i).collect();
        let mut ends: HashMap<Point, Vec<usize>> = HashMap::new();
        for (i, c) in view.constructs.iter().enumerate() {
            if !c.arms.is_empty() {
                ends.entry(c.tail).or_default().push(i);
            }
        }
        ends.values_mut().for_each(|at| at.sort_by_key(|&i| view.constructs[i].span.start));
        let arm_spans = view.constructs.iter().flat_map(|c| c.arms.iter().map(|a| a.span)).collect();
        let index = view.constructs.iter().enumerate().map(|(i, c)| (c as *const Construct, i)).collect();
        let mut at_span: HashMap<Span, Vec<usize>> = HashMap::new();
        for (i, c) in view.constructs.iter().enumerate() {
            at_span.entry(c.span).or_default().push(i);
        }
        let bodies = Bodies::of(view);
        let aims = aims(view, &bodies);
        let mut jumps: Vec<Vec<Point>> = Vec::new();
        let mut jumps_to: HashMap<(Aim, LeaveKind), usize> = HashMap::new();
        // A jump that computes the name it lands on may land on any label of
        // its callable.
        let computes = |l: &Leave| l.kind == LeaveKind::Jump && l.target == LeaveTarget::Nearest;
        let anywhere: HashSet<Option<usize>> = view.leaves.iter().filter(|l| computes(l)).map(|l| bodies.holding(l.span)).collect();
        let named: HashSet<Aim> = aims.iter().copied().filter(|a| matches!(a, Aim::Statement(_))).collect();
        let mut labels: HashMap<Option<usize>, Vec<Label>> = HashMap::new();
        for (i, l) in view.landings.iter().enumerate() {
            let body = bodies.holding(l.span);
            if named.contains(&Aim::Statement(i)) || anywhere.contains(&body) {
                labels.entry(body).or_default().push(Label { span: l.span, passes: false });
            }
        }
        labels.values_mut().for_each(|ls| ls.sort_unstable_by_key(|l| l.span.start));
        let mut landed: Vec<Point> = labels.values().flatten().map(|l| l.span.start).collect();
        landed.sort_unstable();
        let mut crossed = Crossed::default();
        let finals: Vec<(usize, Span)> = view.constructs.iter().enumerate().filter(|(_, c)| c.arms.iter().any(|a| a.role == ArmRole::Finally)).map(|(k, c)| (k, c.span)).collect();
        for (l, &aim) in view.leaves.iter().zip(&aims) {
            let last = crossed.leave(view, &bodies, &finals, l, aim);
            let aim = match aim {
                Aim::Statement(i) => Aim::Label(bodies.holding(view.landings[i].span)),
                Aim::Out if computes(l) => Aim::Label(bodies.holding(l.span)),
                aim => aim,
            };
            if let Some(last) = last {
                let out = crossed.out_of.entry((aim, l.kind)).or_default();
                if !out.contains(&last) {
                    out.push(last);
                }
                continue;
            }
            let of = *jumps_to.entry((aim, l.kind)).or_insert_with(|| {
                jumps.push(Vec::new());
                jumps.len() - 1
            });
            jumps[of].push(l.span.start);
        }
        for from in &mut jumps {
            from.sort_unstable();
            from.dedup();
        }
        let mut out_of_blocks: Vec<usize> = (0..aims.len()).filter(|&l| matches!(aims[l], Aim::Block(_))).collect();
        out_of_blocks.sort_by_key(|&l| view.leaves[l].span.start);
        let mut outs: HashMap<Span, Point> = HashMap::new();
        for &l in out_of_blocks.iter().rev() {
            if let Aim::Block(k) = aims[l] {
                outs.insert(view.constructs[k].span, view.leaves[l].span.start);
            }
        }
        let left_blocks = Nest::of(outs.keys().copied().collect());
        let first_out = left_blocks.spans.iter().map(|s| outs[s]).collect();
        let n = arms.len();
        let mut plan = JoinPlan { view, leaves: vec![false; n], jumps_off: vec![false; n], gone: vec![false; view.constructs.len()], gates: vec![Vec::new(); n], arms, around, tests, tests_around, index, at_span, ends, arm_spans, drops: Default::default(), aims, jumps, jumps_to, tree: Default::default(), passed: Default::default(), ends_arm: Vec::new(), joins_none: Vec::new(), outward: Vec::new(), tests_outward: Vec::new(), links: Vec::new(), joining: Vec::new(), out_of_blocks, left_blocks, first_out, landed, labels, crossed, bodies };
        plan.mark_passing();
        plan.mark_leaving();
        for &g in &view.gates {
            if let Some(i) = plan.holding_arm(g) {
                plan.gates[i].push(g);
            }
        }
        plan.mark_joining();
        plan.mark_links();
        plan
    }

    fn mark_passing(&mut self) {
        let mut labels = std::mem::take(&mut self.labels);
        let mut left: Vec<Point> = self.view.leaves.iter().filter(|l| l.kind != LeaveKind::Jump).map(|l| l.span.start).collect();
        left.sort_unstable();
        for of in labels.values_mut() {
            for i in 1..of.len() {
                let (from, to) = (of[i - 1].span.start, of[i].span.start);
                let leaves = left.get(left.partition_point(|&l| l < from)).is_some_and(|&l| l < to);
                of[i - 1].passes = !leaves && self.holding_ix(from).next() == self.holding_ix(to).next();
            }
        }
        self.labels = labels;
    }

    fn mark_links(&mut self) {
        self.tests_outward = doubled(&self.tests_around);
        // A branch of one operand, run where its test goes one way.
        let operand = |c: &Construct| match (c.kind, c.cond, c.arms.as_slice()) {
            (ControlKind::Branch, Some(cond), [a]) if cond.end <= a.span.start => a.role.went().filter(|_| a.role != ArmRole::Unset),
            _ => None,
        };
        let constructs = &self.view.constructs;
        let tested = |i: usize| &constructs[self.tests[i]];
        let mut links = vec![Link::default(); self.tests.len()];
        for i in 0..links.len() {
            let c = tested(i);
            let read_by_its_own = |c: &Construct| self.is_lifted(c) || self.tests_of(c.span).any(|k| self.starts_every_arm(&constructs[k]));
            links[i].follows = operand(c).is_some() && read_by_its_own(c) && {
                let test = c.cond.expect("only constructs with a test are listed");
                self.at_span.get(&test).into_iter().flatten().any(|&k| operand(&constructs[k]).is_some())
            };
            links[i].last = c.span.end;
        }
        // Outer ones come first.
        for i in 0..links.len() {
            let next = self.tests_around[i].filter(|&n| links[n].follows && operand(tested(i)).is_some() && tested(n).cond == Some(tested(i).span));
            let (turns, ends, last) = match next {
                Some(n) if operand(tested(n)) == operand(tested(i)) => (links[n].turns, links[n].ends, links[n].last),
                Some(n) => (Some(n), links[n].ends, links[n].last),
                None => (self.tests_around[i], self.tests_around[i], links[i].last),
            };
            links[i] = Link { next: next.is_some(), turns, ends, last, ..links[i] };
        }
        self.links = links;
    }

    fn mark_joining(&mut self) {
        let view = self.view;
        let mut ends_arm = vec![None; view.constructs.len()];
        for (k, c) in view.constructs.iter().enumerate().filter(|(_, c)| c.kind == ControlKind::Branch) {
            for (a, arm) in c.arms.iter().enumerate() {
                if let Some(inner) = self.closing(c, arm, Writes::NONE).filter(|i| i.kind == ControlKind::Branch) {
                    ends_arm[self.ix(inner)] = Some((k, a));
                }
            }
        }
        self.ends_arm = ends_arm;
        self.outward = doubled(&self.around);
        for i in 0..self.arms.len() {
            let (k, a) = self.arms[i];
            let c = &view.constructs[k];
            let none = self.ends_arm[k].is_some() && self.arm_after(c, &c.arms[a]).is_none() && !runs_out_of_order(c);
            self.joins_none.push(none);
            // The arms around one come before it.
            let on = if none { self.around[i].and_then(|o| self.joining[o]) } else { Some(i) };
            self.joining.push(on);
        }
    }

    /// The innermost arm holding `s` that `s` runs in. A callable written
    /// inside an arm (`f(sub { return 1 })`, `local $SIG{ALRM} = sub { die }`)
    /// runs where it is called: its leaves, its calls and its throws are its
    /// own, and the arm runs on past it.
    fn holding_arm(&self, s: Span) -> Option<usize> {
        let i = self.holding_ix(s.start).find(|&i| contains(self.arm_span(i), s))?;
        (!self.in_callable_within(self.arm_span(i), s)).then_some(i)
    }

    /// Whether `s` sits in a callable's body written inside `arm`.
    fn in_callable_within(&self, arm: Span, s: Span) -> bool {
        self.bodies.holding(s).is_some_and(|b| contains(arm, self.bodies.at.spans[b]))
    }

    /// Marks every arm control never comes out of: one a leaving statement
    /// sits in with no arm between them, or one holding a branch that leaves
    /// on every path. Inner constructs are decided before the arms around
    /// them. A jump out of a block leaves the arms inside the block, and
    /// comes out past it: neither the block's own arm nor one around it.
    fn mark_leaving(&mut self) {
        let view = self.view;
        for (i, l) in view.leaves.iter().enumerate() {
            let aim = self.aims[i];
            if aim == Aim::Through {
                continue;
            }
            let Some(i) = self.holding_arm(l.span).filter(|&i| !self.comes_out_past(i, l.span)) else { continue };
            match aim {
                Aim::Block(k) if !self.arm_inside(k, i) => self.mark_jumped_off(k, i),
                _ => self.mark_left(i),
            }
        }
        let mut order: Vec<usize> = (0..self.view.constructs.len()).collect();
        order.sort_by_key(|&k| {
            let s = self.view.constructs[k].span;
            (std::cmp::Reverse(s.start), s.end)
        });
        for k in order {
            let c = &view.constructs[k];
            let has = |b: bool| c.arms.iter().any(|a| a.role.went() == Some(b));
            let gone = match c.kind {
                ControlKind::Branch => has(true) && has(false) && (0..c.arms.len()).all(|a| self.leaves[self.arm_ix(k, a)]),
                // A try is gone when no path comes out of it.
                ControlKind::Try { .. } => {
                    let mut out = Vec::new();
                    self.try_points(c, &mut out, Writes::NONE);
                    !self.comes_out(&out)
                }
                // A block is gone when its body leaves: a body a jump out of
                // the block runs ahead of the leave never counts as left.
                ControlKind::Block { .. } => !c.arms.is_empty() && (0..c.arms.len()).all(|a| self.leaves[self.arm_ix(k, a)]),
                _ => false,
            };
            if !gone {
                continue;
            }
            self.gone[k] = true;
            let holder = self
                .holding_ix(c.span.start)
                .find(|&i| self.arms[i].0 != k && contains(self.arm_span(i), c.span))
                .filter(|&i| !self.in_callable_within(self.arm_span(i), c.span));
            let Some(i) = holder.filter(|&i| !self.comes_out_past(i, c.span)) else { continue };
            let first = self.out_of_blocks.partition_point(|&l| view.leaves[l].span.start < c.span.start);
            let inside = self.out_of_blocks[first..].iter().take_while(|&&l| view.leaves[l].span.start <= c.span.end);
            let lands = inside.copied().filter_map(|l| match self.aims[l] {
                Aim::Block(k) if contains(c.span, view.leaves[l].span) && !contains(c.span, view.constructs[k].span) && !self.arm_inside(k, i) => Some((l, k)),
                _ => None,
            });
            let lands = lands.min().map(|(_, k)| k);
            match lands {
                Some(k) => self.mark_jumped_off(k, i),
                None => self.mark_left(i),
            }
        }
    }

    /// Control in arm `i` ends in a jump past block `k`: where the arm is
    /// the block's body, the body's end is never reached.
    fn mark_jumped_off(&mut self, k: usize, i: usize) {
        let body = self.arm_span(i);
        if let Some(a) = self.view.constructs[k].arms.iter().position(|a| a.span == body) {
            let own = self.arm_ix(k, a);
            self.jumps_off[own] = true;
        }
    }

    /// Whether arm `i` belongs to a construct inside block `k`'s body.
    fn arm_inside(&self, k: usize, i: usize) -> bool {
        let inner = self.arms[i].0;
        inner != k && self.view.constructs[k].arms.iter().any(|a| contains(a.span, self.view.constructs[inner].span))
    }

    /// Whether control may come out of arm `i` though `at`, in it, leaves
    /// ([`Self::jumped_past_in`]). Where the arm is the body of a block a jump
    /// left before `at`, it comes out by that jump alone: the body's end is
    /// never reached.
    fn comes_out_past(&mut self, i: usize, at: Span) -> bool {
        let region = self.arm_span(i);
        if self.landed_past(region, at) {
            return true;
        }
        let left = self.left_before(region, at);
        self.jumps_off[i] |= left;
        left
    }

    /// Whether control may come out of `region` though `at`, in it, leaves: a
    /// jump lands past `at` there, or leaves a block around `at` inside the
    /// region before control reaches it.
    fn jumped_past_in(&self, region: Span, at: Span) -> bool {
        self.landed_past(region, at) || self.left_before(region, at)
    }

    /// Whether a jump lands past `at` in `region`.
    fn landed_past(&self, region: Span, at: Span) -> bool {
        self.landed.get(self.landed.partition_point(|&l| l < at.end)).is_some_and(|&l| l <= region.end)
    }

    /// Whether a jump ahead of `at` leaves a block around it inside `region`.
    /// A jump at or past `at` runs only once control is there, so where `at`
    /// leaves, the jump never runs.
    fn left_before(&self, region: Span, at: Span) -> bool {
        let mut around = self.left_blocks.holding(at).take_while(|&b| contains(region, self.left_blocks.spans[b]));
        around.any(|b| self.first_out[b] < at.start)
    }

    /// Marks arm `i` left, and every arm on the same code: an `else` two
    /// constructs both name (an `if` and the `elif` its chain lifts) is one
    /// arm of each.
    fn mark_left(&mut self, i: usize) {
        let span = self.arm_span(i);
        let mut j = i;
        while j > 0 && self.arm_span(j - 1) == span {
            j -= 1;
        }
        while j < self.arms.len() && self.arm_span(j) == span {
            self.leaves[j] = true;
            j += 1;
        }
    }

    fn arm_span(&self, i: usize) -> Span {
        let (c, a) = self.arms[i];
        self.view.constructs[c].arms[a].span
    }

    fn arm_ix(&self, c: usize, a: usize) -> usize {
        let s = self.view.constructs[c].arms[a].span;
        let first = self.arms.partition_point(|&k| {
            let t = self.arm_span_of(k);
            (t.start, std::cmp::Reverse(t.end)) < (s.start, std::cmp::Reverse(s.end))
        });
        (first..self.arms.len()).find(|&i| self.arms[i] == (c, a)).expect("every arm is indexed")
    }

    fn arm_span_of(&self, (c, a): (usize, usize)) -> Span {
        self.view.constructs[c].arms[a].span
    }

    /// The arms holding `at`, innermost first, as indices into `arms`.
    fn holding_ix(&self, at: Point) -> impl Iterator<Item = usize> + '_ {
        let last = self.arms.partition_point(|&k| self.arm_span_of(k).start <= at);
        std::iter::successors(last.checked_sub(1), move |&i| self.around[i]).filter(move |&i| self.arm_span(i).end >= at)
    }

    /// The arms holding `at`, innermost first, as `(construct, arm)`.
    pub fn arms_holding(&self, at: Point) -> impl Iterator<Item = (&'v Construct, &'v Arm)> + '_ {
        self.holding_ix(at).map(move |i| {
            let (c, a) = self.arms[i];
            (&self.view.constructs[c], &self.view.constructs[c].arms[a])
        })
    }

    /// The branches and loops whose test holds a write at `written` that
    /// text order alone does not carry on: one in an arm of a branch in the
    /// test (`A && ($x = f())`), so the place stands past the test, and in
    /// each arm, as the way the test went left it; or any at all, where an
    /// arm or a loop's step is spelled between the test and what it sends
    /// control to ([`runs_out_of_order`]), or the test is a loop's:
    /// the next pass's test starts from what this one's wrote (`while (my
    /// $x = shift @q)`). Innermost first.
    ///
    /// Outward along a chain of operands (`A && B || C`) only the links that
    /// may find the place otherwise than the one before are given: past an
    /// operand that something says something of the place in, and past the
    /// first link of the other sort. `A && B && C` runs `C` with what let `B`
    /// run, and from `(A && B) || C` on the place holds what either way out
    /// of `A && B` left, whatever the links after it do.
    pub fn deciding_tests<'s>(&'s self, written: Span, touches: Option<&'s super::Touches<'_>>) -> impl Iterator<Item = &'v Construct> + 's {
        let cond = |i: usize| self.view.constructs[self.tests[i]].cond.expect("only constructs with a test are listed");
        let last = self.tests.partition_point(|&k| self.view.constructs[k].cond.is_some_and(|s| s.start <= written.start));
        let arm_in = move |test: Span| {
            self.arms_holding(written.start)
                .take_while(move |(k, _)| contains(test, k.span))
                .any(|(k, a)| k.kind == ControlKind::Branch && contains(a.span, written))
        };
        std::iter::successors(last.checked_sub(1).map(|i| (i, true)), move |&(i, fresh)| {
            let Some(touches) = touches.filter(|_| contains(cond(i), written) && self.links[i].next) else {
                return Some((self.tests_around[i]?, true));
            };
            // Past the link of the other sort only another touch matters.
            let quiet = if fresh { self.links[i].turns } else { self.links[i].ends };
            let furthest = quiet.map_or(self.links[i].last, |q| cond(q).end);
            let Some(said) = touches.first_in(self.view.constructs[self.tests[i]].arms[0].span.start, furthest) else {
                return quiet.map(|q| (q, !self.links[q].follows));
            };
            // The one it is said in the last operand of.
            let mut at = i;
            for out in self.tests_outward.iter().rev() {
                if let Some(o) = out[at].filter(|&o| cond(o).end < said) {
                    at = o;
                }
            }
            Some((self.tests_around[at]?, true))
        })
            .map(|(i, _)| i)
            .filter(move |&i| contains(cond(i), written))
            .map(|i| &self.view.constructs[self.tests[i]])
            .filter(move |k| matches!(k.kind, ControlKind::Loop { .. }) || runs_out_of_order(k) || k.cond.is_some_and(arm_in))
            .filter(|k| matches!(k.kind, ControlKind::Branch | ControlKind::Loop { .. }))
    }

    /// The joins `c` mints for a place written in its test
    /// ([`Self::deciding_tests`]): past it, and where each arm the test
    /// sends control to starts, the place as the test left it going that
    /// way. `A && B` going well went through `B`, so an `if`'s block never
    /// sees the place as a failed `A` left it.
    ///
    /// `past_unread` says nothing reads the place where `c` itself ends
    /// ([`Holding::past_unread`]), so no join is laid there.
    pub fn tested_joins(&self, c: &'v Construct, bound_from: Option<Point>, writes: Writes<'_>, pass: Pass, past_unread: bool) -> Vec<BranchJoin> {
        use crate::model::witnesses::JoinRole;
        let Some(cond) = c.cond else { return Vec::new() };
        let looped = matches!(c.kind, ControlKind::Loop { .. });
        let mut out = match looped {
            true => self.loop_joins(c, bound_from, writes, pass),
            false if self.is_lifted(c) || past_unread => Vec::new(),
            false => vec![self.after_join(c, bound_from, writes)],
        };
        let mut start = |role: JoinRole, of: Span, until: Option<Point>, mut arms: Vec<JoinArm>| {
            self.keep_bound(&mut arms, bound_from);
            if !arms.is_empty() {
                out.push(BranchJoin { role, of, lands: vec![of.start], until, arms });
            }
        };
        // Nothing the test left is out of text order for an arm it runs
        // straight into, once one before it has started from the test
        // (`A && ($x = f()) && B && C`: `C` reads what `B` did).
        let straight = self.starts_every_arm(c)
            && !runs_out_of_order(c)
            && self.last_operand(cond).is_some_and(|last| !writes.at.made_in(last));
        for a in c.arms.iter().filter(|a| self.tested_into(c, a).is_some()) {
            let arms = self.tested_paths(c, cond, self.tested_into(c, a), writes);
            let one = matches!(arms.as_slice(), [p] if p.untaken.is_none() && p.from.is_none());
            if one && straight && cond.end <= a.span.start {
                continue;
            }
            // One column on, so what the test proves over the arm is the
            // inner fact and stands on top of what the test left.
            let until = (a.span.end <= cond.start).then(|| past(a.span));
            start(JoinRole::Tested, a.span, until, arms);
        }
        // A test spelled after its arms runs before them, from the value
        // entering the construct; a loop's head lands there already.
        if !looped && c.arms.iter().all(|a| a.span.end <= cond.start) {
            start(JoinRole::ArmStart, cond, None, vec![read(before(c.span.start))]);
        }
        out
    }

    /// The way the test of `c` goes where it sends control to arm `a`;
    /// `None` for an arm no test does, as what a loop runs before its first.
    fn tested_into(&self, c: &Construct, a: &Arm) -> Option<bool> {
        match (c.kind, a.role) {
            (ControlKind::Loop { once: true, .. }, _) => None,
            (_, ArmRole::Body) => Some(!c.until),
            (_, role) => role.went(),
        }
    }

    /// The last test after `k`'s own that decides the arm of `k` starting at
    /// `s` and writes the place, with the way it goes there. A chain whose
    /// clauses stand side by side (php's `elseif`) lists its `else` under
    /// each test before it, and the last of them is what the `else` runs from.
    fn later_test(&self, k: &Construct, s: Point, writes: Writes<'_>) -> Option<Decider<'v>> {
        self.arms_holding(s)
            .filter(|(j, a)| a.span.start == s && j.kind == ControlKind::Branch && j.cond.map(|c| c.start) > k.cond.map(|c| c.start))
            .filter_map(|(j, a)| Some(Decider { construct: j, arm: a, cond: j.cond?, went: self.tested_into(j, a) }))
            .filter(|j| writes.at.made_in(j.cond))
            .max_by_key(|j| j.cond.start)
    }

    /// Whether the test of `c` sends control to every arm of it but a step.
    fn starts_every_arm(&self, c: &Construct) -> bool {
        c.arms.iter().all(|a| a.role == ArmRole::Step || self.tested_into(c, a).is_some())
    }

    /// The one operand the branch spelled `span` ends with (`B` of
    /// `A && B`).
    fn last_operand(&self, span: Span) -> Option<Span> {
        let k = self.at_span.get(&span)?.iter().map(|&i| &self.view.constructs[i]).find(|k| k.kind == ControlKind::Branch)?;
        match k.arms.as_slice() {
            [arm] => Some(arm.span),
            _ => None,
        }
    }

    /// Whether some path through `c` (or a construct closing one of its
    /// arms) is one control never comes out of, or may not be: past a gate.
    pub fn drops_a_path(&self, c: &'v Construct) -> bool {
        let d = self.drops(c);
        d.leaves || d.gated
    }

    fn drops(&self, c: &'v Construct) -> Drops {
        let all = self.drops.get_or_init(|| {
            let mut drops = vec![Drops::default(); self.view.constructs.len()];
            // What closes an arm lies inside its construct, so is decided first.
            let mut order: Vec<usize> = (0..drops.len()).collect();
            order.sort_by_key(|&k| (std::cmp::Reverse(self.view.constructs[k].span.start), self.view.constructs[k].span.end));
            for k in order {
                let c = &self.view.constructs[k];
                for (a, arm) in c.arms.iter().enumerate() {
                    let i = self.arm_ix(k, a);
                    let closing = self.closing(c, arm, Writes::NONE).map(|k| drops[self.ix(k)]).unwrap_or_default();
                    drops[k].leaves |= self.leaves[i] || closing.leaves;
                    drops[k].gated |= !self.gates[i].is_empty() || closing.gated;
                }
            }
            drops
        });
        all[self.ix(c)]
    }

    fn ix(&self, c: &'v Construct) -> usize {
        self.index[&(c as *const Construct)]
    }

    /// How a call to the callable whose body is `body` can end, as its
    /// statements say: each leave in it, and its end where control comes out
    /// there, each with the calls on its path ([`JoinArm::gates`]). A jump
    /// out of the body to nothing the view models comes back to the caller.
    pub fn body_ends(&self, body: Span) -> Vec<(crate::model::witnesses::Ends, Point, Vec<Span>)> {
        use crate::model::witnesses::Ends;
        let Some(own) = self.bodies.own(body) else { return Vec::new() };
        let direct = |s: Span| {
            !self.jumped_past_in(body, s)
                && !self.holding_ix(s.start).any(|i| contains(self.arm_span(i), s) && contains(body, self.arm_span(i)))
        };
        let mut out = Vec::new();
        let mut cut = false;
        // A throw a try around it in the body catches lands in its handler.
        let caught = |s: Span| {
            self.holding_ix(s.start).filter(|&i| contains(self.arm_span(i), s) && contains(body, self.arm_span(i))).any(|i| {
                let (k, a) = self.arms[i];
                let c = &self.view.constructs[k];
                c.arms[a].role == ArmRole::Tried && Self::catches(c)
            })
        };
        for (l, aim) in own.leaves.iter().map(|&i| (&self.view.leaves[i], self.aims[i])) {
            if l.kind == LeaveKind::Throw && caught(l.span) {
                continue;
            }
            let ends = match (l.kind, aim) {
                (LeaveKind::Throw, _) => Ends::UNWINDS,
                (LeaveKind::Exit, _) => Ends::EXITS,
                (_, Aim::Out) => Ends::COMPLETES,
                _ => continue,
            };
            cut |= direct(l.span);
            out.push((ends, l.span.start, Vec::new()));
        }
        // A construct control never comes out of (a branch whose every arm
        // leaves, a block whose body does), sitting in the body itself,
        // leaves too.
        cut |= own.constructs.iter().map(|&k| (k, &self.view.constructs[k])).any(|(k, c)| {
            matches!(c.kind, ControlKind::Branch | ControlKind::Block { .. }) && self.gone[k] && direct(c.span)
        });
        if !cut {
            let gates = own.gates.iter().copied().filter(|&g| direct(g)).collect();
            out.push((Ends::COMPLETES, body.end, gates));
        }
        out
    }

    /// How a call to `sid`, whose body is `body`, ends, as `Effect` arms on
    /// its `SymbolEffects`: a way out per leave and, where control reaches
    /// it, the body's end past the calls it makes there ([`Self::body_ends`]).
    /// A return anywhere in its own text comes back: one too many only says
    /// a call may come back. A return in a body nested in it (`my $f = sub
    /// { return 1 }`) leaves that body, never this one.
    pub fn effect_arms(&self, sid: super::SymbolId, body: Span) -> Vec<crate::model::witnesses::Witness> {
        use crate::model::witnesses::{Effect, Ends, Witness, WitnessAttachment, WitnessPayload, WitnessSource, EFFECT_ARM_SOURCE};
        let attachment = WitnessAttachment::SymbolEffects(sid);
        let arm = |payload: WitnessPayload, at: Point| Witness {
            attachment: attachment.clone(),
            source: WitnessSource::Builder(EFFECT_ARM_SOURCE.into()),
            payload,
            span: Span { start: at, end: at },
        };
        let mut out: Vec<Witness> = self
            .body_ends(body)
            .into_iter()
            .map(|(ends, at, gates)| {
                let effect = WitnessPayload::Effect(Effect::Ends(ends));
                let payload = match gates.is_empty() {
                    true => effect,
                    false => WitnessPayload::Gated {
                        gates: gates.into_iter().map(WitnessAttachment::Expr).collect(),
                        arm: Some(Box::new(effect)),
                    },
                };
                arm(payload, at)
            })
            .collect();
        if let Some(ret) = self.bodies.own(body).and_then(|b| b.returns.first()) {
            out.push(arm(WitnessPayload::Effect(Effect::Ends(Ends::COMPLETES)), ret.start));
        }
        out
    }

    /// The construct `c` joins with: the one it is wholly an arm of (an
    /// `elsif`), climbing, else itself.
    pub fn lifted_into(&self, mut c: &'v Construct) -> &'v Construct {
        for _ in 0..64 {
            if !self.is_lifted(c) {
                break;
            }
            let Some((outer, _)) = self.arms_holding(c.span.start).find(|(k, a)| a.span == c.span && !std::ptr::eq(*k, c))
            else {
                break;
            };
            c = outer;
        }
        c
    }

    /// The construct at exactly `span` of `kind`, if the view has one.
    pub fn construct_at(&self, span: Span, kind: ControlKind) -> Option<&'v Construct> {
        let view = self.view;
        self.at_span.get(&span)?.iter().map(|&i| &view.constructs[i]).find(|c| c.kind == kind)
    }

    /// A branch that is wholly another's arm (an `elsif`) joins with the
    /// construct it is the arm of.
    pub fn is_lifted(&self, c: &Construct) -> bool {
        c.kind == ControlKind::Branch && self.arm_spans.contains(&c.span)
    }

    /// The joins branch `c` mints for a variable bound from `bound_from`:
    /// past it, unless what it is the arm of joins its paths (`is_lifted`),
    /// and the value entering it. Each arm after the first begins from the
    /// value entering the construct, so an arm never sees a sibling's write,
    /// whether or not the language makes an arm a scope. A write held to a
    /// scope (`written_in`, an arm that is a block) is already gone where
    /// the next arm begins, and needs no entry there. A path on which the
    /// variable is not yet bound reaches no read of it.
    pub fn branch_joins(&self, c: &'v Construct, bound_from: Option<Point>, written_in: Span, written: Span, writes: Writes<'_>, past_unread: bool, started: &dyn Fn(Point) -> bool) -> Vec<BranchJoin> {
        use crate::model::witnesses::JoinRole;
        // One arm starts over from no sibling's write.
        if past_unread && c.arms.len() == 1 && !runs_out_of_order(c) {
            return Vec::new();
        }
        let bound = |p: &Point| bound_from.is_none_or(|b| b <= *p);
        let mut out = match past_unread || self.is_lifted(c) || self.ends_an_arm(c, writes) {
            true => Vec::new(),
            false => vec![self.after_join(c, bound_from, writes)],
        };
        let entry = entry_point(c);
        // The first arm starts where the test leaves the variable; the arm
        // holding the write and each one after it that what is said of the
        // place in an arm before would reach start over from the entering
        // value, which stands on through the others. A write in
        // the test runs before every arm, so it starts none over: a start
        // there would read the place from before the test, without the
        // write, and stand on past a scope holding it.
        let own = c.arms.iter().find(|a| contains(a.span, written));
        let starts = own.map_or(Vec::new(), |a| self.starts_over(c, a, writes, started));
        let mut lands: Vec<Point> = starts.into_iter().filter(|&s| s > entry && contains(written_in, at_point(s))).collect();
        // An arm a later test in the chain also decides starts from that
        // test, where it writes the place.
        lands.retain(|&s| {
            let Some(Decider { construct, arm, cond, went }) = self.later_test(c, s, writes) else { return true };
            let mut arms = self.tested_paths(construct, cond, went, writes);
            self.keep_bound(&mut arms, bound_from);
            if !arms.is_empty() {
                out.push(BranchJoin { role: JoinRole::Tested, of: arm.span, lands: vec![s], until: None, arms });
            }
            false
        });
        // A test written after what it guards runs first.
        if let Some(cond) = c.cond.filter(|cond| c.arms.iter().all(|a| a.span.end <= cond.start)) {
            lands.push(cond.start);
        }
        lands.sort();
        lands.dedup();
        // The way the test went for every arm that starts over.
        let first = c.arms.iter().map(|a| a.span.start).min();
        let mut ways = c.arms.iter().filter(|a| lands.contains(&a.span.start) || Some(a.span.start) != first).map(|a| a.role.went());
        let went = ways.next().flatten().filter(|w| ways.all(|o| o == Some(*w)));
        // Unbound on entry, an arm's read never comes from the entry.
        if !lands.is_empty() && bound(&entry) {
            out.push(BranchJoin { role: JoinRole::ArmStart, of: c.span, lands, until: None, arms: self.entry_paths(c, went, writes) });
        }
        out
    }

    /// The joins loop `c` mints for a place bound from `bound_from`
    /// (`docs/adr/cfg-tier.md` §Loops). Its `Head`, where each test runs:
    /// the value entering the loop and the value each pass ends with (past
    /// the step when there is one, else at the body's end and at each
    /// `continue`). Its `Exit`, just past it: the value where the test
    /// fails (past a loop's `else`, which runs there) and at each `break`.
    /// A step's entry (`ArmStart`): the body's end and each `continue`. It
    /// holds over the step alone: the body written after the step runs from
    /// the test, never from the step.
    ///
    /// A test written before the body lands the head there, so a write in
    /// the test stands for the body. Where a step stands between the two (a
    /// C-style `for`) or the body comes first, the head lands at the body
    /// too, unless the test writes: then the body starts from the test
    /// ([`Self::tested_joins`]).
    ///
    /// A place each pass binds afresh ([`Pass`]) joins nothing at the head:
    /// it carries nothing of the last pass. The step still starts from every
    /// way the pass ends.
    pub fn loop_joins(&self, c: &'v Construct, bound_from: Option<Point>, writes: Writes<'_>, pass: Pass) -> Vec<BranchJoin> {
        use crate::model::witnesses::JoinRole;
        let Some(parts) = self.loop_parts(c) else { return Vec::new() };
        let LoopParts { ix, body, step, heads, .. } = parts;
        let span = |a: usize| c.arms[a].span;
        let tested = runs_out_of_order(c) && c.cond.is_some_and(|t| writes.at.made_in(t));
        let continues = self.aimed(ix, LeaveKind::Continue, writes);
        // The value entering is read ahead of every land the loop makes:
        // a C-style `for` with no test lands its step's entry before the
        // body, and a read past it would come from the passes alone.
        let first = step.map(|s| span(s).start).filter(|&s| s < heads[0]).unwrap_or(heads[0]);
        let mut head = vec![read(before(first))];
        let mut out = Vec::new();
        match step {
            Some(s) => {
                let mut entering = continues;
                self.pass_end(c, body, true, &mut entering, writes);
                self.arm_end(c, s, &mut head, writes);
                out.push((JoinRole::ArmStart, vec![span(s).start], Some(past(span(s))), entering));
            }
            None => {
                self.pass_end(c, body, true, &mut head, writes);
                head.extend(continues);
            }
        }
        head.extend(self.aimed(ix, LeaveKind::Redo, writes));
        // What the loop iterates runs once, ahead of the body it is written
        // after: it reads the value entering, never what a pass left.
        let late_list = c.iterates.filter(|l| l.start >= span(body).end).map(|l| (JoinRole::ArmStart, vec![l.start], Some(past(l)), vec![read(before(first))]));
        if pass == Pass::Carries {
            let heads = heads.into_iter().filter(|&h| !tested || h != span(body).start).collect();
            out.push((JoinRole::Head, heads, None, head));
        }
        out.extend(late_list);
        let exits = match pass {
            Pass::Carries => self.exit_points(c, writes),
            Pass::Restores => vec![read(before(first))],
            Pass::Drops => Vec::new(),
        };
        out.push((JoinRole::Exit, vec![landing(c)], None, exits));

        out.into_iter()
            .map(|(role, mut lands, until, mut arms)| {
                self.keep_bound(&mut arms, bound_from);
                in_order(&mut arms);
                lands.sort();
                lands.dedup();
                BranchJoin { role, of: c.span, lands, until, arms }
            })
            .filter(|j| !j.arms.is_empty())
            .collect()
    }

    /// Whether a variable bound at `born` is bound afresh on each pass of
    /// `c`: bound in the test or per-pass binding (`while (my $x = ...)`,
    /// `for x in xs`), in the test or at or after the head, and ahead of the
    /// body. Nothing carries such a binding into the next pass.
    pub fn binds_each_pass(&self, c: &'v Construct, born: Point) -> bool {
        let in_test = c.cond.is_some_and(|t| t.start <= born && born <= t.end);
        matches!(c.kind, ControlKind::Loop { .. })
            && self
                .loop_parts(c)
                .is_some_and(|p| (in_test || p.heads[0] <= born) && born < c.arms[p.body].span.start)
    }

    fn pass_of(&self, c: &'v Construct, site: &WriteSite<'_>) -> Pass {
        match site.bound_from.or(site.born) {
            Some(born) if self.binds_each_pass(c, born) => Pass::Drops,
            _ if (site.localizes)(c) => Pass::Restores,
            _ => Pass::Carries,
        }
    }

    /// A loop's arms by role, and where its head lands, first first.
    fn loop_parts(&self, c: &'v Construct) -> Option<LoopParts> {
        let ix = self.ix(c);
        let role = |r: ArmRole| c.arms.iter().position(|a| a.role == r);
        let (body, step, other) = (role(ArmRole::Body)?, role(ArmRole::Step), role(ArmRole::When(false)));
        let span = |a: usize| c.arms[a].span;
        let once = matches!(c.kind, ControlKind::Loop { once: true, .. });
        let mut heads = vec![span(body).start];
        match c.cond {
            Some(_) if once => {}
            Some(cond) if cond.end <= span(body).start => {
                heads = vec![cond.start];
                if step.is_some_and(|s| span(s).start < span(body).start) {
                    heads.push(span(body).start);
                }
            }
            Some(cond) => heads.push(cond.start),
            None => {}
        }
        heads.extend(other.map(|e| span(e).start));
        // Nothing tests before what the loop iterates has run. A list written
        // after the body (`map { … } @l`) still runs first, but the head
        // lands where the body reads it, ahead of the body.
        if let Some(list) = c.iterates.filter(|l| l.end <= span(body).start) {
            heads.iter_mut().for_each(|h| *h = (*h).max(list.end));
        }
        heads.sort();
        heads.dedup();
        Some(LoopParts { ix, body, step, other, once, heads })
    }

    /// Where a pass through loop `c`'s body comes out: the body's end (past
    /// the test, for a body that runs before it, as it runs the loop `again`
    /// or leaves it).
    fn pass_end(&self, c: &'v Construct, body: usize, again: bool, out: &mut Vec<JoinArm>, writes: Writes<'_>) {
        match c.cond {
            Some(cond) if matches!(c.kind, ControlKind::Loop { once: true, .. }) => {
                let mut ended = Vec::new();
                self.arm_end(c, body, &mut ended, writes);
                if !ended.is_empty() {
                    out.extend(self.tested_paths(c, cond, Some(again != c.until), writes));
                }
            }
            _ => self.arm_end(c, body, out, writes),
        }
    }

    /// The paths out of loop `c`: where its test fails (past its `else`,
    /// which runs there) and each `break` aimed at it.
    fn exit_points(&self, c: &'v Construct, writes: Writes<'_>) -> Vec<JoinArm> {
        let Some(LoopParts { ix, body, other, once, heads, .. }) = self.loop_parts(c) else { return Vec::new() };
        let mut out = Vec::new();
        match (other, c.cond) {
            (Some(e), _) => self.arm_end(c, e, &mut out, writes),
            (None, Some(_)) if once => self.pass_end(c, body, false, &mut out, writes),
            // The test failing is no arm of the loop: what it proves there
            // is the loop's untaken path, as for an `if` with no `else`.
            // A loop that iterates a list tests past it, not past its variable.
            (None, Some(cond)) => out.extend(self.tested_paths(c, cond, Some(c.until), writes).into_iter().map(|p| JoinArm {
                at: p.at.max(heads[0]),
                untaken: Some(Untaken { of: c.span, tested: cond.end }),
                ..p
            })),
            (None, None) => out.push(read(heads[0])),
        }
        out.extend(self.aimed(ix, LeaveKind::Break, writes));
        out
    }

    /// The `kind` jumps aimed at loop `ix`.
    fn aimed(&self, ix: usize, kind: LeaveKind, writes: Writes<'_>) -> Vec<JoinArm> {
        self.aimed_at(Aim::Loop(ix), kind, writes)
    }

    /// The `kind` jumps aimed at `at`: those that go straight there as one
    /// path, and the paths out of each `finally` the others run last.
    fn aimed_at(&self, at: Aim, kind: LeaveKind, writes: Writes<'_>) -> Vec<JoinArm> {
        let straight = self.jumps_to.get(&(at, kind)).and_then(|&of| self.jumping(&read(self.jumps[of][0]), Jumps { of, from: 0 }));
        let mut out = Vec::from_iter(straight);
        for &k in self.crossed.out_of.get(&(at, kind)).into_iter().flatten() {
            self.finally_ends(k, &mut out, writes);
        }
        out
    }

    /// Where control comes out of the `finally` of try `k`.
    fn finally_ends(&self, k: usize, out: &mut Vec<JoinArm>, writes: Writes<'_>) {
        let c = &self.view.constructs[k];
        if let Some(f) = c.arms.iter().position(|a| a.role == ArmRole::Finally) {
            self.arm_end(c, f, out, writes);
        }
    }

    /// `path` as what is left of `jumps`.
    fn jumping(&self, path: &JoinArm, jumps: Jumps) -> Option<JoinArm> {
        let left = &self.jumps[jumps.of][jumps.from..];
        Some(JoinArm { at: *left.first()?, jumps: (left.len() > 1).then_some(jumps), ..path.clone() })
    }

    /// `arms`, less the paths from before the place is bound.
    fn keep_bound(&self, arms: &mut Vec<JoinArm>, bound_from: Option<Point>) {
        let Some(bound) = bound_from else { return };
        let kept = std::mem::take(arms).into_iter().filter_map(|a| match a.jumps {
            Some(Jumps { of, from }) => self.jumping(&a, Jumps { of, from: from.max(self.jumps[of].partition_point(|&p| p < bound)) }),
            None => (bound <= a.at).then_some(a),
        });
        *arms = kept.collect();
    }

    /// `arms` with the jumps told apart that a place reads differently at:
    /// one path for those no change stands between, where `changed(p)` is
    /// where the place next changes from `p` on.
    pub(super) fn told_apart(&self, arms: &[JoinArm], changed: &dyn Fn(Point) -> Option<Point>) -> Vec<JoinArm> {
        let mut out = Vec::with_capacity(arms.len());
        for a in arms {
            let mut left = Some(a.clone());
            while let Some(path) = left {
                left = path.jumps.and_then(|Jumps { of, from }| {
                    let next = changed(path.at)?;
                    // A change where one leaves is one before the next.
                    let past = self.jumps[of].partition_point(|&p| p < next).max(from + 1);
                    self.jumping(&path, Jumps { of, from: past })
                });
                out.push(JoinArm { jumps: None, ..path });
            }
        }
        in_order(&mut out);
        out
    }

    /// The join past block `c`: what its body leaves, and what each jump
    /// out of it carries; and the one at its start, where a `redo` runs it
    /// again.
    pub fn block_joins(&self, c: &'v Construct, bound_from: Option<Point>, writes: Writes<'_>) -> Vec<BranchJoin> {
        use crate::model::witnesses::JoinRole;
        let mut out = vec![self.after_join(c, bound_from, writes)];
        // A body run again starts from the value entering or from what each
        // `redo` left.
        let again = self.aimed_at(Aim::Block(self.ix(c)), LeaveKind::Redo, writes);
        if let (Some(body), false) = (c.arms.first().map(|a| a.span.start), again.is_empty()) {
            let mut arms: Vec<JoinArm> = std::iter::once(read(before(body))).chain(again).collect();
            self.keep_bound(&mut arms, bound_from);
            out.push(BranchJoin { role: JoinRole::Head, of: c.span, lands: vec![body], until: None, arms });
        }
        out.retain(|j| !j.arms.is_empty());
        out
    }

    /// The join past `c` for a place bound from `bound_from`.
    fn after_join(&self, c: &'v Construct, bound_from: Option<Point>, writes: Writes<'_>) -> BranchJoin {
        use crate::model::witnesses::JoinRole;
        let past = Ways::Past(self.ix(c));
        let mut arms = match self.named(past, read(c.tail), writes).as_slice() {
            [JoinArm { from: Some(own), .. }] if *own == past => self.ways_out(c, writes),
            named => named.to_vec(),
        };
        self.keep_bound(&mut arms, bound_from);
        in_order(&mut arms);
        BranchJoin { role: JoinRole::After, of: c.span, lands: vec![landing(c)], until: None, arms }
    }

    /// `ways`, as a join of its own for the paths that name them
    /// ([`JoinArm::from`]): a part of theirs, landing nowhere.
    fn shared_join(&self, ways: Ways, bound_from: Option<Point>, writes: Writes<'_>) -> BranchJoin {
        let c = &self.view.constructs[ways.construct()];
        let mut arms = self.named_ways(ways, writes);
        self.keep_bound(&mut arms, bound_from);
        in_order(&mut arms);
        BranchJoin { role: ways.role(), of: c.span, lands: Vec::new(), until: None, arms }
    }

    /// The paths `ways` names.
    fn named_ways(&self, ways: Ways, writes: Writes<'_>) -> Vec<JoinArm> {
        let c = &self.view.constructs[ways.construct()];
        match (ways, self.untaken_path(c, writes)) {
            (Ways::Past(_), _) => self.ways_out(c, writes),
            (Ways::Unrun(_), Some((_, went, Some(cond)))) => self.tested_paths(c, cond, Some(went), writes),
            (Ways::Unrun(_), _) => vec![read(entry_point(c))],
        }
    }

    /// The path through `c` on which none of its arms run, where its test
    /// can send control there. A test that is itself a branch has paths of
    /// its own to get there by, which this one names.
    fn unrun(&self, c: &'v Construct, writes: Writes<'_>) -> Vec<JoinArm> {
        let Some((untaken, _, cond)) = self.untaken_path(c, writes) else { return Vec::new() };
        let on = |at| JoinArm { untaken: Some(untaken), ..read(at) };
        let Some(cond) = cond else { return vec![on(entry_point(c))] };
        let tail = c.cond_tail.unwrap_or(cond.end);
        match self.closing_branch(c, cond, tail, writes) {
            Some(_) => self.named(Ways::Unrun(self.ix(c)), on(tail), writes),
            None => vec![on(tail)],
        }
    }

    /// The path `on` as any of `ways`, for the place of `writes`: by the
    /// innermost ones that hold everything touching it, and one path for
    /// all of those before and after them, which never do.
    fn named(&self, ways: Ways, on: JoinArm, writes: Writes<'_>) -> Vec<JoinArm> {
        use super::ways::Through;
        let on_path = |p: JoinArm| JoinArm { arm: on.arm, untaken: on.untaken, gates: p.gates.iter().chain(&on.gates).cloned().collect(), ..p };
        let through = writes.touches.map_or(Through::Own, |t| self.ways().through(ways, t));
        match through {
            Through::Own => vec![JoinArm { from: Some(ways), ..on }],
            Through::Run(paths) => paths.into_iter().map(on_path).collect(),
            Through::Inner { runs, ways: inner, namer, at, gates } => {
                let c = &self.view.constructs[ways.construct()];
                let past = [namer, Some(inner)].into_iter().flatten().filter(|_| matches!(ways, Ways::Past(_))).find_map(|w| match w {
                    Ways::Past(k) => Some(&self.view.constructs[k]).filter(|k| self.read_past(c, k, writes)),
                    Ways::Unrun(_) => None,
                });
                let through = match past {
                    Some(k) => JoinArm { gates, ..read(landing(k)) },
                    None => JoinArm { from: Some(inner), gates, ..read(at) },
                };
                runs.into_iter().chain([through]).map(on_path).collect()
            }
        }
    }

    /// Where the tests that prove something of each place where no arm runs
    /// sit: the path past one is its own, though nothing on it names the
    /// place.
    pub fn proved_at<'p>(&self, proofs: &Proofs<'p>) -> HashMap<&'p super::Place, Vec<Point>> {
        let mut out: HashMap<&'p super::Place, Vec<Point>> = HashMap::new();
        for (of, places) in &proofs.0 {
            let on = self.at_span.get(of).into_iter().flatten().map(|&k| &self.view.constructs[k]);
            let at: Vec<Point> = on.flat_map(|c| c.cond.map(|s| s.start).into_iter().chain(c.arms.iter().take(1).map(|a| a.span.start))).chain([of.start]).collect();
            for &place in places.keys() {
                out.entry(place).or_default().extend(&at);
            }
        }
        out
    }

    /// The file's ways out, each construct's inside those that name it.
    fn ways(&self) -> &super::ways::WayTree {
        self.tree.get_or_init(|| {
            use super::ways::{Found, WayTree};
            let mut found: Vec<Found> = Vec::new();
            let mut left: Vec<Ways> = (0..self.view.constructs.len()).rev().map(Ways::Past).collect();
            let mut seen: HashSet<Ways> = HashSet::new();
            while let Some(ways) = left.pop() {
                if !seen.insert(ways) {
                    continue;
                }
                let c = &self.view.constructs[ways.construct()];
                // A macro's `if` stands at its one token, its arm where the
                // body is spelled: what touches the arm touches a way out.
                let over = match ways {
                    Ways::Past(_) => c.arms.iter().fold(c.span, |s, a| Span { start: s.start.min(a.span.start), end: s.end.max(a.span.end) }),
                    Ways::Unrun(_) => c.cond.unwrap_or(c.span),
                };
                let ahead = c.cond.is_some_and(|cond| c.arms.iter().any(|a| a.span.start < cond.end));
                let arms = self.named_ways(ways, Writes::NONE);
                left.extend(arms.iter().filter_map(|a| a.from));
                let uneven = matches!(ways, Ways::Past(_)) && (c.kind != ControlKind::Branch || ahead);
                found.push(Found { ways, start: over.start, end: over.end, arms, uneven });
            }
            WayTree::new(found)
        })
    }

    /// What the gates of the paths handed out name of the file's ways out:
    /// how each comes out, for every place alike.
    pub fn comes_out_witnesses(&self) -> Vec<crate::model::witnesses::Witness> {
        use crate::model::witnesses::{Effect, Ends, Witness, WitnessAttachment, WitnessPayload, WitnessSource, EFFECT_ARM_SOURCE};
        let parts = self.tree.get().map_or(Vec::new(), |t| t.parts());
        let passed = self.passed.borrow().iter().map(|&ix| (super::WayPart::Past { arm: ix as u32 }, vec![self.gates[ix].iter().map(|&g| Gate::Call(g)).collect()])).collect::<Vec<_>>();
        let start = Point { row: 0, column: 0 };
        let comes = |part, gates: Vec<Gate>| Witness {
            attachment: WitnessAttachment::ComesOut(part),
            source: WitnessSource::Builder(EFFECT_ARM_SOURCE.into()),
            payload: WitnessPayload::Gated {
                gates: gates.into_iter().map(Gate::attachment).collect(),
                arm: Some(Box::new(WitnessPayload::Effect(Effect::Ends(Ends::COMPLETES)))),
            },
            span: Span { start, end: start },
        };
        parts.into_iter().chain(passed).flat_map(|(part, ways)| ways.into_iter().map(move |gates| comes(part, gates))).collect()
    }

    /// Each path out of `c`: one that is any way out of a construct ending
    /// inside it names that construct.
    fn ways_out(&self, c: &'v Construct, writes: Writes<'_>) -> Vec<JoinArm> {
        if let ControlKind::Loop { .. } = c.kind {
            return self.exit_points(c, writes);
        }
        // A block comes out at its body's end and at each jump that
        // leaves it.
        let mut arms = Vec::new();
        self.arm_points(c, &mut arms, writes);
        arms
    }

    /// `arms`, each path that names a construct replaced by that construct's
    /// ways out.
    pub fn spelled_out(&self, arms: Vec<JoinArm>, writes: Writes<'_>) -> Vec<JoinArm> {
        let mut out = Vec::new();
        let mut left: Vec<JoinArm> = arms.into_iter().rev().collect();
        while let Some(p) = left.pop() {
            let Some(k) = p.from else {
                out.push(p);
                continue;
            };
            let ways = self.named_ways(k, writes);
            left.extend(ways.into_iter().rev().map(|w| JoinArm {
                untaken: p.untaken.or(w.untaken),
                gates: w.gates.iter().chain(&p.gates).cloned().collect(),
                ..w
            }));
        }
        out
    }

    /// Whether control comes out by any of `arms`.
    fn comes_out(&self, arms: &[JoinArm]) -> bool {
        arms.iter().any(|p| match p.from {
            Some(k) => crate::util::stack::with_stack_headroom(|| self.comes_out(&self.named_ways(k, Writes::NONE))),
            None => true,
        })
    }

    /// The construct at `of` as a test every place it proves something about
    /// asks of ([`GuardTest::joins`]); `None` where no way on is gone, so it
    /// joins none of them. What a path is does not depend on the place, so a
    /// test of many places (`$h->{a} && $h->{b} && …`) walks its paths once.
    pub fn guard_test(&self, of: Span, asserts: bool) -> Option<GuardTest<'_, 'v>> {
        // A statement that asserts leaves where its test fails and comes out
        // of itself only where it held: one way on, which no arm runs.
        if asserts {
            return Some(GuardTest { plan: self, start: of, own: None, left: true });
        }
        // A loop's test holding never leads out of it: only failing does.
        let looped = self.construct_at(of, ControlKind::Loop { once: false, catches: Catches::Both });
        let c = self.lifted_into(self.construct_at(of, ControlKind::Branch).or(looped)?);
        if !(looped.is_some() || self.drops_a_path(c)) {
            return None;
        }
        let left = looped.is_some() || self.drops(c).leaves;
        Some(GuardTest { plan: self, start: c.span, own: Some(c), left })
    }

    /// Where each path through `c` comes out of it: the end of every arm
    /// control comes out of, and, when no arm runs where the test goes one
    /// way, where the construct is entered.
    fn arm_points(&self, c: &'v Construct, out: &mut Vec<JoinArm>, writes: Writes<'_>) {
        if let ControlKind::Try { .. } = c.kind {
            return self.try_points(c, out, writes);
        }
        self.arm_ends(c, out, writes);
        // A block comes out at its body's end and at each jump that leaves
        // it; a body that leaves leaves first, so no jump in it runs.
        if let ControlKind::Block { catches } = c.kind {
            let ix = self.ix(c);
            if (0..c.arms.len()).any(|a| self.leaves[self.arm_ix(ix, a)]) {
                return;
            }
            for kind in [LeaveKind::Break, LeaveKind::Continue, LeaveKind::Return] {
                if catches.catches(kind) {
                    out.extend(self.aimed_at(Aim::Block(ix), kind, writes));
                }
            }
            return;
        }
        out.extend(self.unrun(c, writes));
    }

    /// Where control comes out at the end of each arm of `c`: arms beside
    /// each other that nothing touches come out as one.
    fn arm_ends(&self, c: &'v Construct, out: &mut Vec<JoinArm>, writes: Writes<'_>) {
        let one = |ai: usize, out: &mut Vec<JoinArm>| self.arm_end(c, ai, out, writes);
        let in_order = || c.kind == ControlKind::Branch && c.arms.windows(2).all(|a| a[0].span.end <= a[1].span.start);
        let Some(touches) = writes.touches.filter(|_| c.arms.len() > 2 && in_order()) else {
            return (0..c.arms.len()).for_each(|ai| one(ai, out));
        };
        let past = Ways::Past(self.ix(c));
        let mut at = 0;
        while let Some(a) = c.arms.get(at) {
            let end = c.arms[c.arms.len() - 1].span.end;
            let touched = touches.first_in(a.span.start, end);
            // The arms up to the one it is in, or up to where it stands
            // between two.
            let quiet = touched.map_or(c.arms.len(), |t| c.arms.partition_point(|a| a.span.end < t));
            match self.ways().run_between(past, a.span.start, c.arms[quiet.max(at + 1) - 1].tail) {
                Some(run) if quiet > at + 1 => out.extend(run),
                _ if quiet > at => one(at, out),
                _ => {}
            }
            at = quiet;
            if c.arms.get(at).is_some_and(|a| touched.is_some_and(|t| a.span.start <= t)) {
                one(at, out);
                at += 1;
            }
        }
    }

    /// The path through branch `c` that runs none of its arms, when its test
    /// can send it there: the way the test went, and the test, unless the
    /// path is read where the construct is entered.
    fn untaken_path(&self, c: &'v Construct, writes: Writes<'_>) -> Option<(Untaken, bool, Option<Span>)> {
        let has = |b: bool| c.arms.iter().any(|a: &Arm| a.role.went() == Some(b));
        // A block tests nothing: its body runs every time it is reached.
        if c.kind != ControlKind::Branch || (has(true) && has(false)) || c.arms.is_empty() {
            return None;
        }
        let entry = entry_point(c);
        // A test spelled after its arms (`$b = "" if $b->m`) still runs
        // first, and the path that skips them leaves with what the test
        // wrote. Text order can't put those writes ahead of the arm's,
        // so that path reads past the test, arm writes and all: a
        // wider answer, never a narrower one.
        let read_past = |cond: &Span| entry == cond.end || (entry < cond.end && writes.at.made_in(*cond));
        let tested = c.cond.map_or(entry, |cond| cond.end);
        Some((Untaken { of: c.span, tested }, !has(true), c.cond.filter(read_past)))
    }

    /// Where control comes out at the end of arm `ai` of `c`: by a way out
    /// of the construct closing it, else at the arm's end, unless control
    /// never comes out of it. A branch that is wholly the arm (an `elsif`)
    /// joins nowhere of its own, so its paths are listed here, the one place
    /// they are.
    fn arm_end(&self, c: &'v Construct, ai: usize, out: &mut Vec<JoinArm>, writes: Writes<'_>) {
        let a = &c.arms[ai];
        let ix = self.arm_ix(self.ix(c), ai);
        // Asked of the arm before what closes it: a branch in what a
        // `return` hands out (`return $x ? 1 : 2`) runs ahead of the leaving.
        if self.leaves[ix] || self.jumps_off[ix] {
            return;
        }
        let from = out.len();
        match self.closing(c, a, writes) {
            Some(inner) if self.read_past(c, inner, writes) => out.push(JoinArm { arm: Some(a.span), ..read(landing(inner)) }),
            Some(inner) => out.extend(self.named(Ways::Past(self.ix(inner)), JoinArm { arm: Some(a.span), ..read(a.tail) }, writes)),
            None => out.push(JoinArm { arm: Some(a.span), ..read(a.tail) }),
        }
        // Every path out of the arm runs past the calls the arm itself makes.
        if !self.gates[ix].is_empty() {
            out[from..].iter_mut().for_each(|p| p.gates.push(self.past_calls(ix)));
        }
    }

    /// Whether a path out of `c` through `inner` reads the place past
    /// `inner` instead of on each of its ways out. A branch's arm holding a
    /// write that gives no kind would carry out the kind its test gave the
    /// place there, so the path comes out past the branch, as the place
    /// stands there. Not where the branch ends with `c` (an `elsif` closing
    /// the arm before it): past it stands the join of `c` itself.
    fn read_past(&self, c: &Construct, inner: &Construct, writes: Writes<'_>) -> bool {
        inner.kind == ControlKind::Branch
            && landing(inner) < landing(c)
            && writes.kindless.is_some_and(|e| inner.arms.iter().any(|a| contains(a.span, e)))
    }

    /// What must come back for control to run through the arm at `ix`, which
    /// makes a call: of many calls, one part every place written there names.
    fn past_calls(&self, ix: usize) -> Gate {
        match self.gates[ix].as_slice() {
            [one] => Gate::Call(*one),
            _ => {
                self.passed.borrow_mut().insert(ix);
                Gate::Way(super::WayPart::Past { arm: ix as u32 })
            }
        }
    }

    /// Where each path through try `c` comes out of it: past its `finally`
    /// where it has one, else the end of its body (or of what runs where
    /// the body completes) and of each handler, and for a quiet try,
    /// wherever its body may unwind ([`Self::unwound`]). Only the paths
    /// that complete go on past a `finally`: one that unwinds runs it and
    /// goes on unwinding.
    fn try_points(&self, c: &'v Construct, out: &mut Vec<JoinArm>, writes: Writes<'_>) {
        let mut completions = Vec::new();
        self.try_completions(c, &mut completions, writes);
        match c.arms.iter().position(|a| a.role == ArmRole::Finally) {
            Some(f) if !writes.at.landing_in(c.arms[f].span).is_empty() => {
                let fin = c.arms[f].span;
                let mut through = Vec::new();
                self.arm_end(c, f, &mut through, writes);
                for p in self.spelled_out(through, writes) {
                    self.through_finally(fin, p, &completions, writes, out, 0);
                }
            }
            // One that writes nothing hands each path on as it came in.
            _ => out.extend(completions),
        }
    }

    /// The paths that complete, as they stand at `p`, a point a path
    /// through `finally` arm `fin` reaches: `p` itself where a write of
    /// the `finally` stands on every path to it, the completing paths
    /// where none does on any, and otherwise the paths out of the latest
    /// construct before `p` that writes, each taken the same way. Reading
    /// `p` itself would join the paths that unwind into the `finally` too.
    fn through_finally(&self, fin: Span, p: JoinArm, completions: &[JoinArm], writes: Writes<'_>, out: &mut Vec<JoinArm>, depth: usize) {
        if p.jumps.is_some() {
            return self.told_apart(&[p], &Some).into_iter().for_each(|p| self.through_finally(fin, p, completions, writes, out, depth));
        }
        let gated = |a: &JoinArm| JoinArm { gates: a.gates.iter().chain(&p.gates).cloned().collect(), ..a.clone() };
        // The innermost arm inside the `finally` around `p`: what runs
        // before `p` on its path is in it, or before its construct.
        let around = self.arms_holding(p.at).filter(|(_, a)| contains(fin, a.span) && a.span != fin).last();
        let region = around.map_or(fin, |(_, a)| a.span);
        let prior: Vec<Point> = writes.at.landing_in(region).iter().map(|w| w.at).take_while(|&w| w <= p.at).collect();
        let level = |w: Point| self.arms_holding(w).filter(|(_, a)| contains(region, a.span) && a.span != region).next().is_none();
        if depth > 32 || prior.iter().any(|&w| level(w)) {
            return out.push(p);
        }
        let latest = self
            .view
            .constructs
            .iter()
            .filter(|k| contains(region, k.span) && k.span != region && k.span.end <= p.at)
            .filter(|k| prior.iter().any(|&w| contains(k.span, at_point(w))))
            .max_by_key(|k| (k.span.end, std::cmp::Reverse(k.span.start)));
        match (latest, around) {
            (Some(k), _) => {
                for a in self.spelled_out(self.after_join(k, None, writes).arms, writes) {
                    self.through_finally(fin, gated(&a), completions, writes, out, depth + 1);
                }
            }
            // Nothing before `p` writes: it stands as the `finally` began.
            (None, None) if prior.is_empty() => out.extend(completions.iter().map(gated)),
            // … or as the branch around it began.
            (None, Some((k, _))) if prior.is_empty() && k.kind == ControlKind::Branch => {
                for e in self.entry_paths(k, None, writes) {
                    self.through_finally(fin, JoinArm { arm: p.arm, untaken: p.untaken, ..gated(&e) }, completions, writes, out, depth + 1);
                }
            }
            // A loop's arm is entered from its own end as well.
            // TODO(finally-loop-paths): read here, the point joins the
            // unwinding entries too; exact is the loop's entry taken back the
            // same way, joined with its body's writes.
            _ => out.push(p),
        }
    }

    /// The paths into what follows try `c`'s body and handlers: its
    /// `finally`, or past it.
    fn try_completions(&self, c: &'v Construct, out: &mut Vec<JoinArm>, writes: Writes<'_>) {
        let k = self.ix(c);
        let role = |r: ArmRole| c.arms.iter().position(|a| a.role == r);
        if let Some(t) = role(ArmRole::Tried) {
            match role(ArmRole::Settled) {
                // What runs where the body completes is reached only so.
                Some(s) if !self.leaves[self.arm_ix(k, t)] => self.arm_end(c, s, out, writes),
                Some(_) => {}
                None => self.arm_end(c, t, out, writes),
            }
        }
        for h in (0..c.arms.len()).filter(|&a| c.arms[a].role == ArmRole::Handler) {
            self.arm_end(c, h, out, writes);
        }
        if c.kind == (ControlKind::Try { quiet: true }) {
            out.extend(self.unwound(c, &[ArmRole::Tried], writes));
        }
    }

    /// The place as it may stand where try `c` unwinds out of its arms of
    /// `roles`: as it entered, or past a write in them that a raise
    /// follows ([`ControlView::raises`]).
    fn unwound(&self, c: &'v Construct, roles: &[ArmRole], writes: Writes<'_>) -> Vec<JoinArm> {
        let arms = c.arms.iter().filter(|a| roles.contains(&a.role)).map(|a| a.span);
        let left = arms.flat_map(|s| writes.at.landing_in(s).iter().filter(move |w| self.raised_after(s, w)));
        std::iter::once(read(entry_point(c))).chain(left.map(|w| read(w.at))).collect()
    }

    /// Whether arm `arm` may unwind after its write `written`: a raise in it
    /// ends past the write, or sits in a loop around it inside the arm, which
    /// runs again; or the raise is the write (a call that sets the place and
    /// then dies). A raise inside the write's own right side ends before it.
    fn raised_after(&self, arm: Span, written: &Written) -> bool {
        let w = written.at;
        let rerun = self
            .view
            .constructs
            .iter()
            .filter(|k| matches!(k.kind, ControlKind::Loop { .. }) && contains(arm, k.span) && contains(k.span, at_point(w)))
            .map(|k| k.span.start)
            .min();
        let from = rerun.unwrap_or(w);
        self.view.raises.iter().any(|&r| contains(arm, r) && (r.end > from || r == written.tokens) && !self.in_callable_within(arm, r))
    }

    /// Whether try `c` catches what its body throws.
    fn catches(c: &Construct) -> bool {
        c.kind == (ControlKind::Try { quiet: true }) || c.arms.iter().any(|a| a.role == ArmRole::Handler)
    }

    /// The joins try `c` mints for a place bound from `bound_from`, written
    /// at `writes` (`docs/adr/cfg-tier.md` §Try): past it (`After`); where
    /// each handler begins, the place as the body may have unwound it;
    /// where what runs on completion begins, the body's end; and where its
    /// `finally` begins, every path into it, unwinding ones included.
    pub fn try_joins(&self, c: &'v Construct, bound_from: Option<Point>, writes: Writes<'_>) -> Vec<BranchJoin> {
        use crate::model::witnesses::JoinRole;
        let arm = |r: ArmRole| c.arms.iter().find(|a| a.role == r);
        let mut out = vec![self.after_join(c, bound_from, writes)];
        let mut push = |of: Span, lands: Vec<Point>, mut arms: Vec<JoinArm>| {
            self.keep_bound(&mut arms, bound_from);
            in_order(&mut arms);
            if !lands.is_empty() && !arms.is_empty() {
                out.push(BranchJoin { role: JoinRole::ArmStart, of, lands, until: None, arms });
            }
        };
        let handlers: Vec<Point> = c.arms.iter().filter(|a| a.role == ArmRole::Handler).map(|a| a.span.start).collect();
        if let Some(t) = arm(ArmRole::Tried) {
            push(t.span, handlers, self.unwound(c, &[ArmRole::Tried], writes));
        }
        if let (Some(t), Some(s)) = (c.arms.iter().position(|a| a.role == ArmRole::Tried), arm(ArmRole::Settled)) {
            let mut ended = Vec::new();
            self.arm_end(c, t, &mut ended, writes);
            push(s.span, vec![s.span.start], ended);
        }
        if let Some(f) = arm(ArmRole::Finally) {
            let mut into = Vec::new();
            self.try_completions(c, &mut into, writes);
            into.extend(self.unwound(c, &[ArmRole::Tried, ArmRole::Handler, ArmRole::Settled], writes));
            for from in self.crossed.into.get(&self.ix(c)).into_iter().flatten() {
                match *from {
                    Entered::Jump(at) => into.push(read(at)),
                    Entered::Past(k) => self.finally_ends(k, &mut into, writes),
                }
            }
            push(f.span, vec![f.span.start], into);
        }
        out
    }

    /// Each path into `c` as its arms and what follows it see the place:
    /// where control leaves its test, when the test runs first
    /// ([`entry_point`]), having gone the way `went` says.
    fn entry_paths(&self, c: &'v Construct, went: Option<bool>, writes: Writes<'_>) -> Vec<JoinArm> {
        match c.cond {
            Some(cond) if entry_point(c) == cond.end => self.tested_paths(c, cond, went, writes),
            _ => vec![read(entry_point(c))],
        }
    }

    /// Each path out of `c`'s test, `cond`, that went the way `went` says
    /// (`None`: either). Read at the test's end alone, the place would hold
    /// what `A` proves over `B` in `A && B` also where `A` failed.
    fn tested_paths(&self, c: &'v Construct, cond: Span, went: Option<bool>, writes: Writes<'_>) -> Vec<JoinArm> {
        self.value_paths(c, cond, c.cond_tail.unwrap_or(cond.end), went, writes)
    }

    /// Each path out of the value `of` inside `c`, ending at `tail`, on
    /// which it went the way `went` says. A branch that closes it (`A && B`,
    /// `p ? A : B`) leaves by the end of an operand, or past one it never
    /// ran. `A && B` holds only by the end of `B`, and `A || B` fails only
    /// there; `A // B` fails there, or where `A` is set and false. A branch
    /// under anything else (`!(A && B)`) may have gone either way.
    ///
    /// `A && B && C` is a branch whose test is a branch: the paths no arm
    /// of the outer runs on are the inner's, so they are named
    /// ([`Self::unrun`]) and each link of the chain lists its own alone.
    fn value_paths(&self, mut c: &'v Construct, mut of: Span, mut tail: Point, went: Option<bool>, writes: Writes<'_>) -> Vec<JoinArm> {
        let mut out = Vec::new();
        while let Some(k) = self.closing_branch(c, of, tail, writes) {
            // Under anything else its ways out are the ones past it.
            if k.span != of {
                return self.named(Ways::Past(self.ix(k)), read(tail), writes);
            }
            match k.arms.as_slice() {
                [arm] if went.is_some_and(|w| arm.role == ArmRole::When(w)) => (c, of, tail) = (k, arm.span, arm.tail),
                _ => {
                    for ai in 0..k.arms.len() {
                        self.arm_end(k, ai, &mut out, writes);
                    }
                    out.extend(self.unrun(k, writes));
                    // Whether the calls a test makes come back is not asked
                    // of what runs after it, on this path as on any other.
                    out.iter_mut().for_each(|p| p.gates.clear());
                    break;
                }
            }
        }
        // A value no branch closes, or a test that never comes out, which
        // runs nothing after it.
        if out.is_empty() {
            out.push(read(tail));
        }
        crate::util::ghost_stats::count_by("joins.test_paths", out.len() as u64);
        out
    }

    /// The outermost branch that closes the part `of` of `c`, at `tail`.
    fn closing_branch(&self, c: &Construct, of: Span, tail: Point, writes: Writes<'_>) -> Option<&'v Construct> {
        self.ending(c, of, tail, writes).find(|k| k.kind == ControlKind::Branch)
    }

    /// The outermost branch or loop inside arm `a` of `c` that ends where
    /// `a` does: its paths are the arm's, since nothing in the arm runs
    /// after it.
    fn closing(&self, c: &Construct, a: &Arm, writes: Writes<'_>) -> Option<&'v Construct> {
        self.ending(c, a.span, a.tail, writes).next()
    }

    /// The constructs in `of`, a part of `c`, that end where it does, at
    /// `tail`, outermost first: the one way a walk goes from a construct into another. Each
    /// is strictly smaller than `c`, so a walk ends. Being in `of` says less:
    /// all of a macro's code stands at its one token, where the test of an
    /// `if` holds the `if`.
    ///
    /// A write landing at the end that the construct does not hold
    /// (`$x = f() || return`, `$x = (A && B)`) runs after it, on every path
    /// out of it, so `of` ends at the write; one in its test (`return unless
    /// defined $r`, which hands `$r` on) runs before its arms.
    fn ending<'s>(&'s self, c: &'s Construct, of: Span, tail: Point, writes: Writes<'s>) -> impl Iterator<Item = &'v Construct> + 's {
        let ends = self.ends.get(&tail).map_or(&[][..], |ends| ends);
        ends[ends.partition_point(|&i| self.view.constructs[i].span.start < of.start)..]
            .iter()
            .map(|&i| &self.view.constructs[i])
            .filter(move |k| k.span != c.span && contains(c.span, k.span) && contains(of, k.span))
            .filter(move |k| !writes.any_past(k, of))
    }
}

/// A test some path past which is gone ([`JoinPlan::guard_test`]).
pub struct GuardTest<'p, 'v> {
    plan: &'p JoinPlan<'v>,
    /// The construct it joins with: the one the test is of, or the one that
    /// is lifted into.
    start: Span,
    /// The construct the first join is past; none for a statement that
    /// asserts, which has one path on.
    own: Option<&'v Construct>,
    /// Whether some path leaves for good, not only past a gate.
    left: bool,
}

/// What the tests of one place have found of the ways out it is read on, for
/// the next one: each test in a chain is past all those before it, so each
/// would walk their ways out again.
pub struct Asked<'t> {
    pub touches: super::Touches<'t>,
    ways: HashMap<ProvedWays, Option<Vec<ProvedArm>>>,
    /// The ways handed out as joins of their own.
    laid: HashSet<Ways>,
}

/// Some ways out, by what says whether they prove anything of a place: what
/// proves the path they are on, and whether the test leaves for good on one.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ProvedWays {
    ways: Ways,
    around: bool,
    left: bool,
}

/// A path of a test's join, with the ways it names.
type ProvedArm = (JoinArm, Option<ProvedWays>);

impl<'t> Asked<'t> {
    pub fn new(touches: super::Touches<'t>) -> Self {
        Asked { touches, ways: HashMap::new(), laid: HashSet::new() }
    }

    /// The joins of the ways `arms` name, each once for the place, the inner
    /// ones first.
    fn lay(&mut self, plan: &JoinPlan<'_>, arms: &[ProvedArm]) -> Vec<BranchJoin> {
        let mut out = Vec::new();
        let mut left: Vec<ProvedWays> = arms.iter().filter_map(|(_, k)| *k).collect();
        while let Some(k) = left.pop() {
            let Some(Some(arms)) = self.ways.get(&k).filter(|_| self.laid.insert(k.ways)) else { continue };
            let of = plan.view.constructs[k.ways.construct()].span;
            out.push(BranchJoin { role: k.ways.role(), of, lands: Vec::new(), until: None, arms: arms.iter().map(|(a, _)| a.clone()).collect() });
            left.extend(arms.iter().filter_map(|(_, k)| *k));
        }
        out.reverse();
        out
    }
}

impl GuardTest<'_, '_> {
    /// The joins the test makes of a place bound from `bound_from`: past its
    /// own construct, then out through each branch around it inside
    /// `within`. One is made only where every path that comes out carries a
    /// proof about the place. A path proves it when no arm runs on it and
    /// the test proves something there (`untaken_proved`), when a test
    /// narrows the place over the code it runs (`narrowed`: its arm, or for
    /// a path no arm runs, its construct, which an arm narrowed around it
    /// answers too), or when its arm holds a construct already joined. Ways
    /// out that nothing `touches` prove nothing of their own, so they are
    /// one path as in a write's join.
    pub fn joins(
        &self,
        asked: &mut Asked<'_>,
        within: Span,
        bound_from: Option<Point>,
        untaken_proved: impl Fn(Span) -> bool,
        narrowed: impl Fn(Span) -> bool,
    ) -> Vec<BranchJoin> {
        use crate::model::witnesses::JoinRole;
        let (plan, start) = (self.plan, self.start);
        let asserts = self.own.is_none();
        if !contains(within, start) || (asserts && !untaken_proved(start)) {
            return Vec::new();
        }
        let mut out: Vec<BranchJoin> = Vec::new();
        if asserts {
            let on = JoinArm { untaken: Some(Untaken { of: start, tested: start.end }), ..read(before(start.start)) };
            out.push(BranchJoin { role: JoinRole::After, of: start, lands: vec![past(start)], until: None, arms: vec![on] });
        }
        let outer = plan
            .arms_holding(start.start)
            .filter(|(k, _)| contains(k.span, start) && k.span != start)
            .take_while(|(_, a)| contains(within, a.span))
            // Past a loop the place holds what its exit joins, which no
            // test inside it decides; a bare block runs once, and comes
            // out where its paths do.
            .take_while(|(k, _)| k.kind == ControlKind::Branch)
            .filter(|(k, _)| !plan.is_lifted(k) && contains(within, k.span))
            .map(|(k, _)| k);
        for past in self.own.into_iter().chain(outer) {
            let after = plan.after_join(past, None, Writes { touches: Some(&asked.touches), ..Writes::NONE });
            let joined = |arm: Span| out.iter().any(|inner: &BranchJoin| contains(arm, inner.of));
            let proves = |a: &JoinArm| match (a.untaken, a.arm) {
                (Some(u), _) => untaken_proved(u.of) || narrowed(u.of),
                // An `elsif` is the whole of the arm it sits in, and its own
                // paths say which of them went through what is joined.
                (None, Some(arm)) => narrowed(arm) || joined(arm) && !a.from.is_some_and(|k| plan.is_lifted(&plan.view.constructs[k.construct()])),
                (None, None) => false,
            };
            // What is joined already proves a path for this test alone.
            let kept = (!out.is_empty()).then(|| std::mem::take(&mut asked.ways));
            let arms = self.proved_arms(&after.arms, bound_from, asked, &proves).filter(|arms| !arms.is_empty());
            let named = arms.as_ref().map_or_else(Vec::new, |arms| asked.lay(plan, arms));
            if let Some(kept) = kept {
                asked.ways = kept;
            }
            let Some(arms) = arms else { break };
            out.extend(named);
            out.push(BranchJoin { arms: arms.into_iter().map(|(a, _)| a).collect(), role: after.role, of: after.of, lands: after.lands.clone(), until: None });
        }
        out
    }

    /// `arms` as the test's join takes them, none where no path comes out,
    /// or `None` where one that comes out proves nothing.
    fn proved_arms(&self, arms: &[JoinArm], bound_from: Option<Point>, asked: &mut Asked<'_>, proves: &dyn Fn(&JoinArm) -> bool) -> Option<Vec<ProvedArm>> {
        crate::util::ghost_stats::count_by("joins.proved_paths", arms.len() as u64);
        let mut arms = arms.to_vec();
        self.plan.keep_bound(&mut arms, bound_from);
        // One path listed here that proves nothing decides it, whatever the
        // named ones say: a chain of tests is not walked to learn that its
        // last link proves nothing.
        if arms.iter().any(|a| a.from.is_none() && a.gates.is_empty() && !proves(a)) {
            return None;
        }
        let mut out = Vec::new();
        for a in arms {
            let mut proved = proves(&a);
            // What proves the path the arm runs on holds on every way out of
            // what ends it.
            let named = a.from.map(|ways| ProvedWays { ways, around: proved, left: self.left });
            if let Some(k) = named {
                if !asked.ways.contains_key(&k) {
                    let inner = self.plan.shared_join(k.ways, None, Writes { touches: Some(&asked.touches), ..Writes::NONE }).arms;
                    let inner = crate::util::stack::with_stack_headroom(|| self.proved_arms(&inner, bound_from, asked, &|a| k.around || proves(a)));
                    asked.ways.insert(k, inner);
                }
                let inner = &asked.ways[&k];
                // Nothing comes out of it, so nothing takes this path.
                if inner.as_ref().is_some_and(Vec::is_empty) {
                    continue;
                }
                proved = inner.is_some();
            }
            // A path past a gate may still not come back. Where it does, it
            // speaks for nothing ([`super::Laid::region`]) if it proves
            // nothing, or if no path leaves but past a gate: then the test
            // drops no path and the value coming in stands.
            let mute = !a.gates.is_empty() && (!self.left || !proved);
            if !mute && !proved {
                return None;
            }
            out.push((JoinArm { mute, ..a }, named));
        }
        Some(out)
    }
}

/// Where a place's joins land and stop: the scopes from the site out, the
/// region the joins stay inside (the binding's scope, or the callable the
/// site runs in, whichever is nearer).
pub struct Reach {
    pub chain: Vec<super::ScopeId>,
    pub stop: super::ScopeId,
    pub within: Span,
}

impl Reach {
    /// The reach of a site in `sid` for a binding living in `home`.
    pub fn of(scopes: &[super::Scope], sid: super::ScopeId, home: super::ScopeId) -> Reach {
        let chain = super::scope_chain_of(scopes, sid);
        let pos = |id: super::ScopeId| chain.iter().position(|&s| s == id);
        let callable = chain
            .iter()
            .copied()
            .find(|&s| scopes[s.0 as usize].kind.is_callable() && !scopes[s.0 as usize].in_place)
            .unwrap_or(*chain.last().unwrap_or(&sid));
        let home_inside = pos(home).is_some_and(|h| pos(callable).is_some_and(|c| h <= c));
        let stop = if home_inside { home } else { callable };
        let within = scopes[stop.0 as usize].span;
        Reach { chain, stop, within }
    }

    /// The innermost scope of the reach holding `span`.
    pub fn holding_scope(&self, scopes: &[super::Scope], span: Span) -> super::ScopeId {
        self.chain.iter().copied().find(|&s| contains(scopes[s.0 as usize].span, span)).unwrap_or(self.stop)
    }

    /// The scope a construct's joins are held to: the innermost of the
    /// reach holding the construct and the furthest point its joins land
    /// at, short of the reach's own end (a construct closing its scope lands
    /// just past it).
    pub fn joins_scope(&self, scopes: &[super::Scope], of: Span, joins: &[BranchJoin]) -> super::ScopeId {
        let furthest = joins.iter().flat_map(|j| j.lands.iter().copied()).fold(of.end, Point::max);
        let held = |s: super::ScopeId| contains(scopes[s.0 as usize].span, of);
        let reaches = |s: super::ScopeId| scopes[s.0 as usize].span.end >= furthest || s == self.stop;
        self.chain.iter().copied().find(|&s| held(s) && reaches(s)).unwrap_or(self.stop)
    }
}

/// A write to a part of a variable (`$a['k'] = v`, `xs.append(v)`): the
/// variable's name and the scope it is written in, where the write lands,
/// and the tokens it spans. It changes what the variable holds, so a
/// construct holding it joins the variable past it, as a rebind does.
#[derive(Debug, Clone)]
pub struct PartWrite {
    pub name: String,
    pub scope: super::ScopeId,
    pub at: Point,
    pub token: Span,
}

/// A write to a lexical variable, where it lands.
#[derive(Debug, Clone, Copy)]
pub struct BoundWrite<'w> {
    pub sym: super::SymbolId,
    pub at: Point,
    /// The scope the write is made in.
    pub scope: super::ScopeId,
    /// Where the write names the variable, where its producer states it.
    pub target: Option<Point>,
    /// A plain assignment to a variable already bound, not its declaration.
    pub reassigns: bool,
    pub leaves: Leaves<'w>,
    /// A write to a part of the variable (`$h{k} = v`, `push @q, v`): it
    /// leaves the variable holding the value it found, grown.
    pub part: bool,
}

/// What a write leaves its variable holding.
#[derive(Debug, Clone, Copy)]
pub enum Leaves<'w> {
    /// The whole value of this expression.
    Value(Span),
    /// What the variable held, or this: an edit in place, a call handed the
    /// variable. What it held is some other write's value or the one the
    /// body found, so a join of all of them may take this alone.
    HeldOr(&'w crate::model::witnesses::WitnessPayload),
    /// The variable as it stands past the write.
    AsItStands,
}

impl Leaves<'_> {
    pub fn stored(value: Option<Span>) -> Self {
        value.map_or(Leaves::AsItStands, Leaves::Value)
    }
}

/// Each later-running body by the callable scope it is the body of: the
/// narrowest callable holding it.
fn bodies_by_scope(scopes: &super::Nested<super::Scope>, bodies: &[CallableBody]) -> HashMap<super::ScopeId, CallableBody> {
    let mut out = HashMap::new();
    for b in bodies {
        if let Some(s) = scopes.around(b.span.start).find(|s| s.kind.is_callable() && contains(s.span, b.span)) {
            out.insert(s.id, *b);
        }
    }
    out
}

/// The later-running bodies `from` sits in that run apart from where
/// `sym` is bound, innermost first: the callables between `from` and the
/// variable's own scope. A closed body holds what it captures by value as
/// it stood at its making and writes none of it back, so the climb stops at
/// one; a capture by reference is the variable itself, so it climbs on.
fn bodies_around(
    scopes: &[super::Scope],
    sym: &super::Symbol,
    from: super::ScopeId,
    bodies: &HashMap<super::ScopeId, CallableBody>,
) -> Vec<(super::ScopeId, CallableBody)> {
    let mut out = Vec::new();
    for s in super::scope_chain_of(scopes, from) {
        let scope = &scopes[s.0 as usize];
        let by_reference = scope.captures.iter().any(|c| c.name == sym.name && c.by == super::CaptureBy::Reference);
        if s == sym.scope || contains(scope.span, sym.span) || (scope.closed && !by_reference) {
            break;
        }
        if let Some(b) = bodies.get(&s) {
            out.push((s, *b));
        }
    }
    out
}

/// Where a stored place (one code this run does not follow may set: a
/// package variable, a module's global, a static) may change under one
/// callable that reads it: on entry, when it has one (whatever ran before
/// it), and at each untraced site (`sites`: the callable's own, each with
/// the span of the innermost scope holding it). A site writes where it ends,
/// so they are taken in that order: what runs inside one (`eval { f() }`)
/// writes before it does. A site the last point laid holds over adds nothing
/// unless a write the callable traces (`written`) lands between the two.
pub fn untraced_points(entry: Option<Span>, sites: &[(Span, Span)], written: &[Point]) -> Vec<UntracedAt> {
    let mut out = Vec::new();
    let mut last: Option<(Point, Span)> = None;
    if let Some(body) = entry {
        out.push(UntracedAt::Entry);
        last = Some((body.start, body));
    }
    let mut by_end: Vec<usize> = (0..sites.len()).collect();
    by_end.sort_by_key(|&i| (sites[i].0.end, std::cmp::Reverse(sites[i].0.start)));
    for i in by_end {
        let (site, holds) = sites[i];
        let at = site.end;
        if let Some((prev, held)) = last {
            // A site that ends the held code (an `eval`, its block) is past it.
            let covered = held.start <= at && at < held.end;
            if covered && !written.iter().any(|w| prev < *w && *w < at) {
                continue;
            }
        }
        out.push(UntracedAt::Site(i));
        last = Some((at, holds));
    }
    out
}

/// A point `untraced_points` lays a write at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UntracedAt {
    Entry,
    /// The index of the site in the slice handed in.
    Site(usize),
}

/// What later-running bodies make of the variables of the code around them
/// (`docs/adr/cfg-tier.md` §Later-running bodies).
///
/// A body reads such a variable as it may stand when it runs: as it stood
/// where the body was made, or as any write from then on leaves it, inside
/// the body or past it (every write, for a body that exists before its
/// text). Where such a write exists the body opens on an `Entry` join of
/// those paths; where none does, nothing can change the variable before the
/// body runs, so the read sees it as made, narrowing included, and nothing
/// is minted. A part written inside a later-running body (`push @q, $x` in
/// a callback) is no path: the place reads open there (`EntryOpen`), as
/// past an escape.
///
/// A body's write reaches the variable wherever the body is called, which
/// is anywhere from its making on (from the variable's binding, for a body
/// that exists before its text). The variable gets one `MayBe` of a `Writes`
/// join of the body's writes there.
///
/// TODO(closure-call-writes): the write reaches the variable only where the
/// body is called; that needs to know which calls can run it.
pub fn body_joins(
    scopes: &super::Nested<super::Scope>,
    symbols: &super::SymbolTable,
    bodies: &[CallableBody],
    refs: super::Rows<'_, super::Ref>,
    writes: &[BoundWrite<'_>],
) -> Vec<crate::model::witnesses::Witness> {
    use super::{Binding, Place, RefKind};
    use crate::model::witnesses::{JoinRole, Witness, WitnessAttachment, WitnessPayload, WitnessSource, JOIN_SOURCE};
    if bodies.is_empty() || writes.is_empty() {
        return Vec::new();
    }
    let body_of = bodies_by_scope(scopes, bodies);
    // The variable as it stands past an edit or a call says all this file
    // learned of it by then, and is read from the code around the bodies.
    // Many bodies writing one variable would each wait on every other, so
    // what one of them wrote is taken alone.
    let writes: Vec<BoundWrite<'_>> = writes
        .iter()
        .map(|w| match (w.leaves, bodies_around(scopes, &symbols[w.sym.0 as usize], w.scope, &body_of).first()) {
            (Leaves::HeldOr(_), None) => BoundWrite { leaves: Leaves::AsItStands, ..*w },
            _ => *w,
        })
        .collect();
    let writes = &writes;
    let mut written: HashMap<super::SymbolId, Vec<&BoundWrite<'_>>> = HashMap::new();
    for w in writes {
        written.entry(w.sym).or_default().push(w);
    }
    let source = || WitnessSource::Builder(JOIN_SOURCE.into());
    let read_of = |sid| WitnessAttachment::Place(Box::new(Place::variable(Binding::Lexical(sid))));
    // A path through a write is the value it stores, which a write made
    // inside a later-running body holds only inside it (`confined_writes`);
    // through anything else it is the variable as it stands there.
    let arm = |join: &WitnessAttachment, sid, at: Point, leaves: Leaves<'_>| Witness {
        attachment: join.clone(),
        source: source(),
        payload: match leaves {
            Leaves::Value(value) => WitnessPayload::Edge(WitnessAttachment::Expr(value)),
            Leaves::HeldOr(written) => written.clone(),
            Leaves::AsItStands => WitnessPayload::Edge(read_of(sid)),
        },
        span: Span { start: at, end: at },
    };
    let mut out = Vec::new();

    // Reads: every body a read sits in that some write can reach first. A
    // part write inside a later-running body reaches every such body, as
    // nothing says which runs first; it is no path of the join (its arm
    // would read the place inside that body, through its own entry, and
    // every body reading and writing one place would wait on every other)
    // but opens what the body reads, as an escape does.
    let inner_part = |w: &BoundWrite<'_>| w.part && !bodies_around(scopes, &symbols[w.sym.0 as usize], w.scope, &body_of).is_empty();
    // A write whose body reads the variable ahead of it may store what the
    // body found there, grown (`$x = [$x]`): the value waits on the entry.
    let mut read_at: HashMap<super::SymbolId, Vec<Point>> = HashMap::new();
    for r in refs.clone().filter(|r| matches!(r.access, super::AccessKind::Read)) {
        if let Some(sid) = r.resolved_symbol().filter(|sid| written.contains_key(sid)) {
            read_at.entry(sid).or_default().push(r.span.start);
        }
    }
    // A pack's reference to a plain write's target says `Read`; the token a
    // write names its variable by reads nothing.
    for (sid, at) in &mut read_at {
        let mut targets: Vec<Point> = written[sid].iter().filter_map(|w| w.target).collect();
        targets.sort_unstable();
        at.retain(|p| targets.binary_search(p).is_err());
        at.sort_unstable();
    }
    let grows = |w: &BoundWrite<'_>| {
        let Some((_, body)) = bodies_around(scopes, &symbols[w.sym.0 as usize], w.scope, &body_of).into_iter().next() else { return false };
        let at = read_at.get(&w.sym).map_or(&[][..], Vec::as_slice);
        match w.leaves {
            Leaves::HeldOr(_) => false,
            Leaves::AsItStands => true,
            Leaves::Value(_) => at.get(at.partition_point(|p| *p < body.span.start)).is_some_and(|p| *p < w.at),
        }
    };
    let mut seen: HashSet<(super::SymbolId, super::ScopeId)> = HashSet::new();
    let mut entries: HashMap<super::SymbolId, EntryWrites> = HashMap::new();
    let mut minted: HashSet<(super::SymbolId, Run)> = HashSet::new();
    for r in refs {
        if !matches!(r.kind, RefKind::Variable | RefKind::ContainerAccess) || !matches!(r.access, super::AccessKind::Read) {
            continue;
        }
        let Some(sid) = r.resolved_symbol() else { continue };
        let Some(ws) = written.get(&sid) else { continue };
        let sym = &symbols[sid.0 as usize];
        for (s, body) in bodies_around(scopes, sym, r.scope, &body_of) {
            let made = scopes[s.0 as usize].span;
            // The body opens past where it is made, so the path read at
            // its making never reads the join it feeds.
            if body.opens <= made.start || !seen.insert((sid, s)) {
                continue;
            }
            let entry = entries.entry(sid).or_insert_with(|| EntryWrites::of(ws, inner_part, grows));
            let from = body.made_before.unwrap_or(made.start);
            let first = if body.hoisted { 0 } else { entry.first_at(from) };
            if !entry.opened && !entry.reaches(first, from) {
                continue;
            }
            let role = if entry.opened { JoinRole::EntryOpen } else { JoinRole::Entry };
            let join = WitnessAttachment::Join { place: Box::new(Place::variable(Binding::Lexical(sid))), of: body.span, role };
            for payload in [WitnessPayload::Reset, WitnessPayload::Edge(join.clone())] {
                out.push(Witness { attachment: read_of(sid), source: source(), payload, span: Span { start: body.opens, end: made.end } });
            }
            out.push(arm(&join, sid, from, Leaves::AsItStands));
            // The entry's own arms, and those of each run it is first to share.
            let mut joins = vec![(join, from, entry.arms_from(first))];
            while let Some((join, at, arms)) = joins.pop() {
                for a in arms {
                    let run = match a {
                        EntryArm::Writes(ws) => {
                            out.extend(ws.iter().map(|w| arm(&join, sid, w.at, w.leaves)));
                            continue;
                        }
                        EntryArm::Shared(run) => run,
                    };
                    let of = entry.span(run);
                    let part = WitnessAttachment::Join { place: Box::new(Place::variable(Binding::Lexical(sid))), of, role: JoinRole::Run };
                    out.push(Witness { attachment: join.clone(), source: source(), payload: WitnessPayload::Edge(part.clone()), span: Span { start: at, end: at } });
                    if minted.insert((sid, run)) {
                        joins.push((part, of.start, entry.arms_of(run)));
                    }
                }
            }
        }
    }

    // Writes: every body a write sits in, joined in past where it is made.
    let mut by_body: HashMap<(super::SymbolId, super::ScopeId), Vec<&BoundWrite<'_>>> = HashMap::new();
    let mut order: Vec<(super::SymbolId, super::ScopeId)> = Vec::new();
    for w in writes {
        let sym = &symbols[w.sym.0 as usize];
        for (s, _) in bodies_around(scopes, sym, w.scope, &body_of) {
            let ats = by_body.entry((w.sym, s)).or_insert_with(|| {
                order.push((w.sym, s));
                Vec::new()
            });
            ats.push(w);
        }
    }
    // Named subs run in any order, any number of times: what any of them
    // may leave a place holding is one value, the join of all their writes,
    // read past the variable's binding everywhere. One join per place (keyed
    // by the variable's own span), so every read asks the same question and
    // the cycle through the bodies' writes is solved once.
    let mut hoisted_maybe: HashSet<super::SymbolId> = HashSet::new();
    for key in order {
        let (sid, s) = key;
        let body = body_of[&s];
        // A part written inside a body made at a point (a closure) is
        // written whenever the body runs, which nothing here says: past the
        // body the variable holds what it held where the body was made, its
        // parts open, rather than each write read back through the body's
        // own entry, which every later read of the place would wait on.
        let opens = !body.hoisted;
        let (opened, kept): (Vec<&BoundWrite<'_>>, Vec<&BoundWrite<'_>>) = by_body[&key].iter().partition(|w| opens && w.part);
        let role = if opened.is_empty() { JoinRole::Writes } else { JoinRole::WritesOpen };
        let shared = body.hoisted && opened.is_empty();
        // The shared join is named by where the variable is bound: an empty
        // span there, which no read sits in (a read inside `of` is the
        // body's own, which a per-body join leaves out).
        let of = match shared {
            true => {
                let at = symbols[sid.0 as usize].span.start;
                Span { start: at, end: at }
            }
            false => body.span,
        };
        let join = WitnessAttachment::Join { place: Box::new(Place::variable(Binding::Lexical(sid))), of, role };
        let from = match body.hoisted {
            true => symbols[sid.0 as usize].span.start,
            false => scopes[s.0 as usize].span.end,
        };
        if !shared || hoisted_maybe.insert(sid) {
            out.push(Witness { attachment: read_of(sid), source: source(), payload: WitnessPayload::MayBe(join.clone()), span: Span { start: from, end: from } });
        }
        if !opened.is_empty() {
            out.push(arm(&join, sid, body.made_before.unwrap_or(scopes[s.0 as usize].span.start), Leaves::AsItStands));
        }
        out.extend(kept.iter().map(|w| arm(&join, sid, w.at, w.leaves)));
    }
    out
}

/// Where a local that keeps its value starts each run of the code around it,
/// past its declaration: from the value it was first given, which the first
/// run alone writes, or as another run left it: at the end of that code,
/// where a statement in it leaves, or, a run that died, with a value some
/// later assignment never replaced. Whoever was handed the variable itself
/// (`handed_on`) may write it between runs.
// TODO(kept-key-after-death): a key written twice in one run, which died in
// between, is read as the second write alone. A `BoundWrite` does not say
// which key it writes, and an arm per key write is quadratic in the keys.
pub fn kept_joins(
    scopes: &super::Nested<super::Scope>,
    symbols: &super::SymbolTable,
    view: &ControlView,
    writes: &[BoundWrite<'_>],
    handed_on: &HashSet<super::SymbolId>,
) -> Vec<crate::model::witnesses::Witness> {
    use super::{Binding, Place};
    use crate::model::witnesses::{JoinRole, StatedType, Witness, WitnessAttachment, WitnessPayload, WitnessSource, JOIN_SOURCE};
    // Where the declaration has stored its value, and whether anything else
    // writes it.
    let mut kept: std::collections::BTreeMap<super::SymbolId, (Point, bool, Vec<Point>)> = Default::default();
    for w in writes.iter().filter(|w| symbols[w.sym.0 as usize].keeps_its_value()) {
        let (bound, written, replaced) = kept.entry(w.sym).or_insert_with(|| (symbols[w.sym.0 as usize].span.end, false, Vec::new()));
        match w.part || w.reassigns {
            true => *written = true,
            false => *bound = (*bound).max(w.at),
        }
        if w.reassigns {
            replaced.push(before(w.at));
        }
    }
    let mut out = Vec::new();
    for (sid, (bound, written, replaced)) in kept {
        let run = Span { start: bound, end: scopes[symbols[sid.0 as usize].scope.0 as usize].span.end };
        let place = Place::variable(Binding::Lexical(sid));
        let handed_on = handed_on.contains(&sid);
        if !written && !handed_on {
            continue;
        }
        let read = WitnessAttachment::Place(Box::new(place.clone()));
        let join = WitnessAttachment::Join { place: Box::new(place), of: run, role: JoinRole::Head };
        let mut fact = |attachment: &WitnessAttachment, payload, at| {
            out.push(Witness { attachment: attachment.clone(), source: WitnessSource::Builder(JOIN_SOURCE.into()), payload, span: at_point(at) });
        };
        let lands = past(at_point(bound));
        fact(&read, WitnessPayload::Reset, lands);
        fact(&read, WitnessPayload::Edge(join.clone()), lands);
        let left = view.leaves.iter().map(|l| l.span).chain(view.returns.iter().copied()).filter(|l| contains(run, *l)).map(|l| l.end);
        let ends: std::collections::BTreeSet<Point> = left.chain(replaced).chain([bound, run.end]).collect();
        for at in ends {
            fact(&join, WitnessPayload::Edge(read.clone()), at);
        }
        if handed_on {
            fact(&join, StatedType::unknown().into(), run.end);
        }
    }
    out
}

/// The shortest run of writes the entries share: a shorter one costs an
/// entry a handful of arms of its own.
const SHARED_ENTRY_MIN: usize = 16;

/// The writes to one variable that the bodies reading it may see at their
/// entry. A named sub sees all of them and a body made at a point those from
/// there on, so a file whose N subs each write and read one variable has
/// N × N (body, write) pairs. The bodies share them instead, as runs to the
/// last write that are one `Shared` join each ([`Run`]), named by the span
/// from its first write to its last (no body's span starts where a write
/// lands).
struct EntryWrites<'w> {
    /// Some later-running body writes a part of the variable: every entry
    /// reads open, and such a write is no arm.
    opened: bool,
    kept: Vec<&'w BoundWrite<'w>>,
    /// The kept writes that store a value of their own, and those that may
    /// grow the one the body found.
    fresh: Vec<&'w BoundWrite<'w>>,
    grown: Vec<&'w BoundWrite<'w>>,
    any_reassigns: bool,
}

/// A run of writes the entries share as one join.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Run {
    /// Every write: what a body that sees them all reads, so the recursion
    /// through the writes that grow the value is one, solved once.
    All,
    /// The fresh writes from one on: a block of them, and the run from the
    /// block's end. A block is a power of two long and starts at a multiple
    /// of its length, so a run is at most log N blocks deep and N runs hold
    /// N log N writes between them. Runs nest rather than stand side by side
    /// in an entry: a run's values are weighed against each other once,
    /// where it is joined, and not again in every body.
    FreshFrom(usize),
}

/// Arms of an entry, or of a run.
enum EntryArm<'e, 'w> {
    /// Each write an arm of its own.
    Writes(&'e [&'w BoundWrite<'w>]),
    Shared(Run),
}

impl<'w> EntryWrites<'w> {
    fn of(ws: &[&'w BoundWrite<'w>], inner_part: impl Fn(&BoundWrite<'_>) -> bool, grows: impl Fn(&BoundWrite<'_>) -> bool) -> Self {
        let mut kept: Vec<&BoundWrite<'_>> = ws.iter().copied().filter(|w| !inner_part(w)).collect();
        kept.sort_by_key(|w| w.at);
        let (grown, fresh) = kept.iter().copied().partition(|w| grows(w));
        EntryWrites { opened: kept.len() < ws.len(), any_reassigns: kept.iter().any(|w| w.reassigns), kept, fresh, grown }
    }

    fn first_at(&self, from: Point) -> usize {
        self.kept.iter().take_while(|w| w.at < from).count()
    }

    /// Whether a write from `first` on changes what a body made at `from`
    /// reads there: one that rebinds, or one after it is made.
    fn reaches(&self, first: usize, from: Point) -> bool {
        first < self.kept.len() && (self.any_reassigns || self.kept[self.kept.len() - 1].at >= from)
    }

    /// The writes from `first` on, as arms. Those that may grow the value are
    /// never shared short of [`Run::All`]: each waits on its own body's
    /// entry, and a join of them between the two is one more recursion inside
    /// every entry's.
    fn arms_from(&self, first: usize) -> Vec<EntryArm<'_, 'w>> {
        let Some(from) = self.kept.get(first).map(|w| w.at) else { return Vec::new() };
        if first == 0 {
            return vec![if self.kept.len() < SHARED_ENTRY_MIN { EntryArm::Writes(&self.kept) } else { EntryArm::Shared(Run::All) }];
        }
        let grown = &self.grown[self.grown.partition_point(|w| w.at < from)..];
        [EntryArm::Writes(grown)].into_iter().chain(self.fresh_from(self.fresh.partition_point(|w| w.at < from))).collect()
    }

    /// The fresh writes from `at` on: block after block up to the first one
    /// long enough to share, and the run from there.
    fn fresh_from(&self, at: usize) -> Vec<EntryArm<'_, 'w>> {
        let mut end = at;
        while end < self.fresh.len() && self.block(end) < SHARED_ENTRY_MIN {
            end += self.block(end);
        }
        let run = (end < self.fresh.len()).then_some(EntryArm::Shared(Run::FreshFrom(end)));
        [EntryArm::Writes(&self.fresh[at..end])].into_iter().chain(run).collect()
    }

    /// How long the block of fresh writes starting at `at` is.
    fn block(&self, at: usize) -> usize {
        1 << at.trailing_zeros().min((self.fresh.len() - at).ilog2())
    }

    /// The arms of a run's own join.
    fn arms_of(&self, run: Run) -> Vec<EntryArm<'_, 'w>> {
        match run {
            Run::All => vec![EntryArm::Writes(&self.kept)],
            Run::FreshFrom(at) => {
                let end = at + self.block(at);
                [EntryArm::Writes(&self.fresh[at..end])].into_iter().chain(self.fresh_from(end)).collect()
            }
        }
    }

    /// From a run's first write to its last.
    fn span(&self, run: Run) -> Span {
        let ws = match run {
            Run::All => &self.kept[..],
            Run::FreshFrom(at) => &self.fresh[at..],
        };
        Span { start: ws[0].at, end: ws[ws.len() - 1].at }
    }
}

/// Where each write made inside a later-running body stops holding: the
/// end of the innermost such body it sits in, past which the variable
/// reads it through that body's `MayBe`; `None` where the body ends on the
/// write. Keyed by the written place and the write's site, for
/// `WitnessBag::confine_writes`.
pub fn confined_writes(
    scopes: &super::Nested<super::Scope>,
    symbols: &super::SymbolTable,
    bodies: &[CallableBody],
    writes: &[BoundWrite<'_>],
) -> HashMap<(crate::model::witnesses::WitnessAttachment, Point), Option<Point>> {
    use super::{Binding, Place};
    let body_of = bodies_by_scope(scopes, bodies);
    let mut out = HashMap::new();
    for w in writes {
        let sym = &symbols[w.sym.0 as usize];
        let Some((s, _)) = bodies_around(scopes, sym, w.scope, &body_of).into_iter().next() else { continue };
        let region = super::cut_region(Span { start: w.at, end: scopes[s.0 as usize].span.end }, []);
        let place = crate::model::witnesses::WitnessAttachment::Place(Box::new(Place::variable(Binding::Lexical(w.sym))));
        out.insert((place, w.at), region.map(|r| r.end));
    }
    out
}

/// What each test proves of a place on its construct's untaken path, by
/// construct.
#[derive(Default)]
pub struct Proofs<'p>(HashMap<Span, HashMap<&'p super::Place, crate::model::witnesses::WitnessPayload>>);

impl<'p> Proofs<'p> {
    /// The test of `of` proves `payload` of `place` too: all of them hold.
    pub fn prove(&mut self, of: Span, place: &'p super::Place, payload: &crate::model::witnesses::WitnessPayload) {
        use std::collections::hash_map::Entry;
        match self.0.entry(of).or_default().entry(place) {
            Entry::Vacant(e) => {
                e.insert(payload.clone());
            }
            Entry::Occupied(mut e) => e.get_mut().prove_too(payload),
        }
    }

    pub fn of(&self, construct: &Span, place: &super::Place) -> Option<&crate::model::witnesses::WitnessPayload> {
        self.0.get(construct)?.get(place)
    }
}

/// The arms of `join`: the place as it stands where each path comes out,
/// or, on a path no arm runs, what the test there proves of it.
pub(super) fn join_arms(
    join: &crate::model::witnesses::WitnessAttachment,
    place: &super::Place,
    arms: &[JoinArm],
    proofs: &Proofs<'_>,
    view: &ControlView,
) -> Vec<crate::model::witnesses::Witness> {
    use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource, JOIN_SOURCE};
    let read = WitnessAttachment::Place(Box::new(place.clone()));
    let arm = |payload, at| Witness {
        attachment: join.clone(),
        source: WitnessSource::Builder(JOIN_SOURCE.into()),
        payload,
        span: Span { start: at, end: at },
    };
    arms.iter()
        .map(|a| {
            let proved = a.untaken.and_then(|Untaken { of, tested }| {
                Some((proofs.of(&of, place)?.clone(), tested))
            });
            let carried = a.carried.map(|first| WitnessAttachment::Join { place: Box::new(place.clone()), of: at_point(first), role: crate::model::witnesses::JoinRole::Shared });
            let w = match (proved, a.from.map(|k| shared(place, view, k)).or(carried)) {
                (Some((payload, tested)), _) => arm(payload, tested),
                (None, Some(part)) => arm(WitnessPayload::Edge(part), a.at),
                (None, None) => arm(WitnessPayload::Edge(read.clone()), a.at),
            };
            // A path past a gate that comes back is one a test proves
            // nothing on (`mute`), so where it runs the region answers
            // nothing and the value coming in stands, as it does where no
            // path leaves.
            gated(w, &a.gates, |inner| (!a.mute).then_some(inner))
        })
        .collect()
}

/// What `place` holds past any of `ways`.
fn shared(place: &super::Place, view: &ControlView, ways: Ways) -> crate::model::witnesses::WitnessAttachment {
    use crate::model::witnesses::WitnessAttachment;
    WitnessAttachment::Join { place: Box::new(place.clone()), of: view.constructs[ways.construct()].span, role: ways.role() }
}

/// `w`, holding only where control comes back from every one of `gates`;
/// `inner` decides what it holds when it does.
fn gated(
    w: crate::model::witnesses::Witness,
    gates: &[Gate],
    inner: impl FnOnce(crate::model::witnesses::WitnessPayload) -> Option<crate::model::witnesses::WitnessPayload>,
) -> crate::model::witnesses::Witness {
    use crate::model::witnesses::{Witness, WitnessPayload};
    if gates.is_empty() {
        return w;
    }
    let Witness { attachment, source, payload, span } = w;
    let arm = inner(payload).map(Box::new);
    let gates = gates.iter().map(|g| g.clone().attachment()).collect();
    Witness { attachment, source, payload: WitnessPayload::Gated { gates, arm }, span }
}

/// What a pack's tests prove, by place, for the joins they make
/// ([`FileAnalysis::assemble_joins`](super::FileAnalysis::assemble_joins)).
#[derive(Debug, Default)]
pub struct GuardFacts {
    /// Each test's construct, the place it tests, and the scope it sits in.
    pub seeds: Vec<(Span, super::Place, super::ScopeId)>,
    /// What a test proves of its place where no arm of its construct runs.
    pub untaken: Vec<(Span, super::Place, crate::model::witnesses::WitnessPayload)>,
    /// The arms a test narrows its place over.
    pub narrowed: super::HeldRegions<super::Place>,
    /// How far past each construct a test's join can hold: the end of the
    /// statements it runs among.
    pub bounds: HashMap<Span, Point>,
}

impl super::FileAnalysis {
    /// For every write a branch holds, the joins of that branch, from the
    /// write out to the variable's binding (or the callable the write runs
    /// in); for every test that proves something of a place, the region
    /// joins it makes past its construct (`GuardTest::joins`), each cut
    /// where the place is rebound or, for a member place, disturbed
    /// (`place_cut`). For an analysis whose variable facts are bound
    /// (`bind_variable_witnesses`).
    pub(crate) fn assemble_joins(
        &mut self,
        view: &ControlView,
        guards: GuardFacts,
        place_cut: Option<&super::PlaceDisturbanceIndex>,
        stores: Vec<MemberStore>,
        parts: &[PartWrite],
        untraced: &[UntracedWrite],
        handed_on: &HashSet<super::SymbolId>,
    ) {
        use super::{Binding, Place};
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let mut view = std::borrow::Cow::Borrowed(view);
        // A call gates: its callee's own file says how it ends, read on the
        // effect lane at query time.
        let calls = |g: &Span| {
            self.witnesses
                .for_attachment(&WitnessAttachment::Expr(*g))
                .iter()
                .any(|w| matches!(&w.payload, WitnessPayload::Invoke { .. }))
        };
        if !view.gates.iter().all(calls) {
            view.to_mut().gates.retain(calls);
        }
        let plan = JoinPlan::new(&view);
        let effect_arms: Vec<Witness> = view
            .bodies
            .iter()
            .filter(|b| b.readable)
            .filter_map(|b| Some((self.callable_of_body(b.span)?, b.span)))
            .flat_map(|(sid, body)| plan.effect_arms(sid, body))
            .collect();
        // How a member ends rides the class's member, as its return does,
        // so a call that dispatches on a receiver finds it.
        let mut mirrors: Vec<Witness> = Vec::new();
        let mut mirrored: HashSet<WitnessAttachment> = HashSet::new();
        for w in &effect_arms {
            let WitnessAttachment::SymbolEffects(sid) = w.attachment else { continue };
            let sym = &self.symbols[sid.0 as usize];
            let Some(class) = sym.package.clone() else { continue };
            let att = WitnessAttachment::effects_of(class, sym.name.clone());
            if !self.witnesses.for_attachment(&att).is_empty() || !mirrored.insert(att.clone()) {
                continue;
            }
            mirrors.push(Witness {
                attachment: att,
                source: WitnessSource::Builder("effect_arm".into()),
                payload: WitnessPayload::Edge(WitnessAttachment::SymbolEffects(sid)),
                span: sym.span,
            });
        }
        for w in effect_arms.into_iter().chain(mirrors) {
            self.witnesses.push(w);
        }
        // A rebind joins, and so does a write to a part of a variable: an
        // arm's value is the place at its end, its deltas laid over what
        // came in. An arm ending where the write lands (`x = a if c else b`'s
        // `b`) is part of the value written, not around the write.
        let mut rows: Vec<PartWrite> = self
            .flow_edges
            .iter()
            .map(|fe| PartWrite {
                name: fe.target_name.clone(),
                scope: fe.target_scope,
                at: fe.target_at,
                token: fe.target_token.unwrap_or(Span { start: fe.source.start, end: fe.target_at }),
            })
            .chain(parts.iter().cloned())
            .collect();
        let whole = self.flow_edges.len();
        let added: Vec<Option<crate::model::witnesses::WitnessPayload>> = self
            .flow_edges
            .iter()
            .map(|fe| match fe.extraction {
                super::Extraction::HeldOr => self.witnesses.iter_attachment(&crate::model::witnesses::WitnessAttachment::Expr(fe.source)).filter_map(|w| w.payload.added()).last(),
                _ => None,
            })
            .collect();
        let writes: Vec<BoundWrite<'_>> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, w)| match self.variable_binding_of(&w.name, w.at, w.scope).0 {
                Binding::Lexical(sym) => Some(match self.flow_edges.get(i) {
                    Some(fe) => BoundWrite { sym, at: w.at, scope: w.scope, target: fe.target_token.map(|t| t.start), reassigns: fe.reassigns, leaves: added[i].as_ref().map_or(Leaves::stored(fe.stored_value()), Leaves::HeldOr), part: false },
                    // A part write stores no whole value: past a
                    // later-running body the variable may be what it left.
                    None => BoundWrite { sym, at: w.at, scope: w.scope, target: None, reassigns: false, leaves: Leaves::AsItStands, part: true },
                }),
                _ => None,
            })
            .collect();
        debug_assert!(whole <= rows.len());
        // A write laid on a stored variable joins it past the constructs
        // holding it, as a rebind does; it is no body's write to the
        // variable, so later-running bodies take none of it. What it leaves
        // in a local that keeps its value is there on the next run.
        rows.extend(untraced.iter().filter_map(|w| Some(PartWrite { name: w.name.clone()?, scope: w.scope, at: w.lands, token: w.of })));
        // The Perl builder makes these regions as it lowers them.
        self.witnesses.confine_writes(&confined_writes(&self.scopes, self.symbols(), &view.bodies, &writes));
        let left_open = untraced.iter().filter_map(|w| match self.variable_binding_of(w.name.as_deref()?, w.lands, w.scope).0 {
            Binding::Lexical(sym) if self.symbols[sym.0 as usize].keeps_its_value() => {
                Some(BoundWrite { sym, at: w.lands, scope: w.scope, target: None, reassigns: false, leaves: Leaves::AsItStands, part: true })
            }
            _ => None,
        });
        let kept: Vec<BoundWrite<'_>> = writes.iter().copied().chain(left_open).collect();
        let kept = kept_joins(&self.scopes, self.symbols(), &view, &kept, handed_on);
        for w in body_joins(&self.scopes, self.symbols(), &view.bodies, self.refs().every(), &writes).into_iter().chain(kept) {
            self.witnesses.push(w);
        }
        let (states, stores) = self.member_states(stores, &view.returns);
        for w in states {
            self.witnesses.push(w);
        }
        if (view.constructs.is_empty() && view.landings.is_empty()) || (rows.is_empty() && guards.seeds.is_empty() && stores.is_empty()) {
            return;
        }
        let mut minted = Minted::default();
        let mut proofs = Proofs::default();
        for (of, place, payload) in &guards.untaken {
            proofs.prove(*of, place, payload);
        }
        let bound: Vec<(Place, super::ScopeId)> = rows
            .iter()
            .map(|w| {
                let (binding, home) = self.variable_binding_of(&w.name, w.at, w.scope);
                (Place::variable(binding), home)
            })
            .collect();
        // Where each place is written: the points a try's body may unwind
        // from.
        let mut written: HashMap<&Place, Vec<Written>> = HashMap::new();
        for ((place, _), w) in bound.iter().zip(&rows) {
            written.entry(place).or_default().push(Written { at: w.at, tokens: w.token, closing: false, escapes: false });
        }
        for (store, _) in &stores {
            written.entry(&store.place).or_default().push(Written { at: store.at, tokens: store.token, closing: false, escapes: false });
        }
        let mentions = super::Mentions::new(self.refs().every(), self.witnesses.all().iter(), []);
        let proved = plan.proved_at(&proofs);
        let touches: HashMap<&Place, super::Touches<'_>> = written
            .iter()
            .map(|(place, writes)| {
                let root = place.root.lexical().map(|sym| &self.symbols[sym.0 as usize]);
                let own = writes.iter().flat_map(|w| [w.at, w.tokens.start, w.tokens.end]).chain(root.map(|s| s.span.start));
                let own = own.chain(proved.get(place).into_iter().flatten().copied());
                (*place, mentions.of(place, root.map(|s| s.name.as_str()), own))
            })
            .collect();
        let writes_of: HashMap<&Place, WrittenAt> = written.into_iter().map(|(p, ws)| (p, ws.into())).collect();
        let mut laid = super::Laid::new(&plan, &proofs);
        let writes = |place: &Place| Writes { at: &writes_of[place], kindless: None, touches: touches.get(place) };
        for ((place, home), w) in bound.iter().zip(&rows) {
            let at = w.at;
            let bound_from = match place.root {
                Binding::Lexical(sid) => Some(self.symbols[sid.0 as usize].span.start),
                _ => None,
            };
            let site = WriteSite { place, at, scope: w.scope, home: *home, bound_from, born: None, written: w.token, writes: writes(place), held: None, localizes: &|_| false };
            for (scope, join) in plan.write_joins(&self.scopes, &site, &mut minted) {
                laid.join(place, &join, (scope != *home).then(|| self.scopes[scope.0 as usize].span.end));
            }
        }
        let stored = self.flow_edges.iter().zip(&bound).map(|(fe, (place, _))| Stored { place: place.clone(), value: fe.source, at: fe.target_at });
        laid.land(stored);
        // A member's writes join it as a variable's do; its place is its
        // own attachment, with no name to bind.
        for (store, home) in &stores {
            let site = WriteSite {
                place: &store.place,
                at: store.at,
                scope: self.scope_at(store.at).unwrap_or(*home),
                home: *home,
                bound_from: None,
                born: None,
                written: store.token,
                writes: writes(&store.place),
                held: None,
                localizes: &|_| false,
            };
            for (_, join) in plan.write_joins(&self.scopes, &site, &mut minted) {
                laid.join(&store.place, &join, None);
            }
        }
        let stored = stores.iter().filter_map(|(s, _)| Some(Stored { place: s.place.clone(), value: s.value?, at: s.at }));
        laid.land(stored);

        // A test changes nothing a place holds, so its joins hold as
        // regions, and where one answers nothing the value coming in stands.
        let rebinds = self.rebind_index_with(untraced);
        let mut seen: HashSet<(Span, &Place)> = HashSet::new();
        let mut asked_of: HashMap<&Place, Asked<'_>> = HashMap::new();
        for asked in guards.seeds.chunk_by(|a, b| a.0 == b.0) {
            let Some(test) = plan.guard_test(asked[0].0, false) else { continue };
            for (of, place, scope) in asked {
                if !seen.insert((*of, place)) {
                    continue;
                }
                let (home, bound_from) = match &place.root {
                    Binding::Lexical(sym) => (self.symbols[sym.0 as usize].scope, Some(self.symbols[sym.0 as usize].span.start)),
                    Binding::Receiver(sym) => (self.symbols[sym.0 as usize].scope, None),
                    Binding::Arguments(callable) => (*callable, None),
                    Binding::Package(..) => (super::outermost_scope(&self.scopes, *scope), None),
                };
                let reach = Reach::of(&self.scopes, *scope, home);
                let root = place.root.lexical().map(|sym| &self.symbols[sym.0 as usize]);
                let before = asked_of.entry(place).or_insert_with(|| {
                    let own = guards.narrowed.starts(place).chain(proved.get(place).into_iter().flatten().copied());
                    Asked::new(mentions.of(place, root.map(|s| s.name.as_str()), own.chain(root.map(|s| s.span.start))))
                });
                let found = test.joins(
                    before,
                    reach.within,
                    bound_from,
                    |of| proofs.of(&of, place).is_some(),
                    |arm| guards.narrowed.holds(place, arm),
                );
                for after in found {
                    if !minted.join(&place, &after) {
                        continue;
                    }
                    let held = self.scopes[reach.holding_scope(&self.scopes, after.of).0 as usize].span.end;
                    let end = guards.bounds.get(&after.of).map_or(held, |&b| b.min(held));
                    laid.region(place, after, end, |region, _| {
                        match place.is_variable() {
                            true => rebinds.earliest_in(place, region),
                            false => place_cut.and_then(|idx| idx.earliest_in(place, region)),
                        }
                    });
                }
            }
        }

        let comes_out = plan.comes_out_witnesses();
        let laid = laid.into_witnesses(|place| touches.get(place).into_iter().chain(asked_of.get(place).map(|a| &a.touches)).collect());
        for w in laid.into_iter().chain(comes_out) {
            self.witnesses.push(w);
        }
    }
}

impl BranchJoin {
    /// What the join is of `place`.
    pub fn attachment(&self, place: &super::Place) -> crate::model::witnesses::WitnessAttachment {
        crate::model::witnesses::WitnessAttachment::Join { place: Box::new(place.clone()), of: self.of, role: self.role }
    }
}

impl<'v> JoinPlan<'v> {
    /// The joins the write at `site` makes of its place in the constructs
    /// around it, out to the reach's end, each with the scope it is held to:
    /// the one around its own construct, so a sibling arm never sees it. A
    /// construct joins a place once, so a write stops where one before it
    /// went on from.
    pub fn write_joins(&self, scopes: &[super::Scope], site: &WriteSite<'_>, minted: &mut Minted) -> Vec<(super::ScopeId, BranchJoin)> {
        use crate::model::witnesses::JoinRole;
        let reach = Reach::of(scopes, site.scope, site.home);
        let mut out = Vec::new();
        self.landing_joins(scopes, site, &reach, minted, &mut out);
        for Holding { construct: c, tested, past_unread, written_in } in self.holding(scopes, site, &reach, minted) {
            let (bound_from, writes) = (site.bound_from, site.writes);
            let pass = || self.pass_of(c, site);
            let joins = match c.kind {
                _ if writes.opened_by(c) => continue,
                // Bound in the test, it reaches the body straight from there.
                ControlKind::Loop { .. } if pass() == Pass::Drops => self.loop_joins(c, bound_from, writes, Pass::Drops),
                _ if tested => self.tested_joins(c, bound_from, writes, pass(), past_unread),
                ControlKind::Branch => self.branch_joins(c, bound_from, written_in, site.written, writes, past_unread, &|s| minted.started(site.place, s)),
                ControlKind::Loop { .. } => self.loop_joins(c, bound_from, writes, pass()),
                ControlKind::Try { .. } => self.try_joins(c, bound_from, writes),
                ControlKind::Block { .. } => self.block_joins(c, bound_from, writes),
            };
            for mut join in joins {
                let starts = c.kind == ControlKind::Branch && join.role == JoinRole::ArmStart && join.of == c.span;
                if starts {
                    join.lands.retain(|&s| minted.starts.insert((site.place.clone(), s)));
                    if join.lands.is_empty() {
                        continue;
                    }
                }
                self.name_ways(site, &mut join, minted, &reach, &mut out);
                let new = minted.join(site.place, &join);
                // Laid already, for an arm this write is not the first to
                // start over: it lands here too.
                if !new && starts {
                    join.arms.clear();
                    out.push((reach.joins_scope(scopes, join.of, std::slice::from_ref(&join)), join));
                } else if !join.arms.is_empty() && new {
                    out.push((reach.joins_scope(scopes, join.of, std::slice::from_ref(&join)), join));
                }
            }
        }
        out
    }

    /// The joins at the statements a `goto` lands on in the callable the
    /// write at `site` runs in: the place as control runs into the statement,
    /// or as any of the callable's jumps to a label carries it. A jump may
    /// cross any construct, so a write anywhere in the callable may be what
    /// one carries; the first write of a place asks for all of them.
    ///
    /// Every label reads one join of all the jumps, so L labels and J jumps
    /// cost a place L + J and not L × J, and one whose code says nothing of
    /// the place before the next label is no landing of it.
    fn landing_joins(&self, scopes: &[super::Scope], site: &WriteSite<'_>, reach: &Reach, minted: &mut Minted, out: &mut Vec<(super::ScopeId, BranchJoin)>) {
        use crate::model::witnesses::JoinRole;
        let body = self.bodies.holding(site.written);
        let Some(labels) = self.labels.get(&body) else { return };
        if !minted.landed.insert((site.place.clone(), body)) {
            return;
        }
        let first = labels[0].span.start;
        let mut arms = self.aimed_at(Aim::Label(body), LeaveKind::Jump, site.writes);
        self.keep_bound(&mut arms, site.bound_from);
        in_order(&mut arms);
        if arms.is_empty() {
            return;
        }
        out.push((reach.stop, BranchJoin { role: JoinRole::Shared, of: at_point(first), lands: Vec::new(), until: None, arms }));
        let quiet = |i: usize| {
            let l = &labels[i];
            l.passes && site.writes.touches.is_some_and(|t| t.first_in(l.span.start, labels[i + 1].span.start).is_none())
        };
        let bound = |p: Point| site.bound_from.or(site.born).is_none_or(|b| b <= p);
        let mut looped: HashSet<usize> = HashSet::new();
        for (i, l) in labels.iter().enumerate() {
            let at = l.span.start;
            if !contains(reach.within, l.span) || !bound(at) || quiet(i) {
                continue;
            }
            let carried = JoinArm { carried: Some(first), ..read(at) };
            let join = BranchJoin { role: JoinRole::Head, of: l.span, lands: vec![at], until: None, arms: vec![read(before(at)), carried] };
            if minted.join(site.place, &join) {
                out.push((reach.stop, join));
            }
            // What a jump brings into a loop goes round it.
            for (c, a) in self.arms_holding(at).filter(|(c, _)| matches!(c.kind, ControlKind::Loop { .. })) {
                if !contains(reach.within, a.span) || !looped.insert(self.ix(c)) {
                    continue;
                }
                for mut join in self.loop_joins(c, site.bound_from, site.writes, self.pass_of(c, site)) {
                    self.name_ways(site, &mut join, minted, reach, out);
                    if !join.arms.is_empty() && minted.join(site.place, &join) {
                        out.push((reach.joins_scope(scopes, join.of, std::slice::from_ref(&join)), join));
                    }
                }
            }
        }
    }

    /// Lays the join of each construct an arm of `join` names, and drops the
    /// arms naming one no path the place is bound on comes out of.
    fn name_ways(&self, site: &WriteSite<'_>, join: &mut BranchJoin, minted: &mut Minted, reach: &Reach, out: &mut Vec<(super::ScopeId, BranchJoin)>) {
        join.arms.retain(|a| {
            let Some(k) = a.from else { return true };
            let named = (site.place.clone(), self.view.constructs[k.construct()].span, k.role());
            if let Some(&comes_out) = minted.ways.get(&named) {
                return comes_out;
            }
            let mut ways = self.shared_join(k, site.bound_from, site.writes);
            crate::util::stack::with_stack_headroom(|| self.name_ways(site, &mut ways, minted, reach, out));
            let comes_out = !ways.arms.is_empty();
            minted.ways.insert(named, comes_out);
            if comes_out && minted.join(site.place, &ways) {
                out.push((reach.stop, ways));
            }
            comes_out
        });
    }

    /// The constructs around the write at `site` no write of its place has
    /// been carried out of yet, innermost first.
    fn holding(&self, scopes: &[super::Scope], site: &WriteSite<'_>, reach: &Reach, minted: &mut Minted) -> Vec<Holding<'v>> {
        let within = |s: Span| contains(reach.within, s);
        let mut around: Vec<(&'v Construct, bool)> = Vec::new();
        // An arm ending where the write lands (`$x = $c ? 1 : 2`'s `2`) is
        // part of the value written, not around the write.
        // The construct another arm was carried out of: this arm still
        // starts from where the test left the place.
        let mut only_starts = None;
        for (c, a) in self.arms_joining(site) {
            if !within(a.span) {
                break;
            }
            if !minted.holds(site, self.ix(c), false) {
                if c.kind == ControlKind::Branch && !self.starts_over(c, a, site.writes, &|s| minted.started(site.place, s)).is_empty() {
                    only_starts = Some(self.ix(c));
                    around.push((c, false));
                }
                break;
            }
            around.push((c, false));
        }
        for c in self.deciding_tests(site.written, site.writes.touches) {
            if !within(c.span) || !minted.holds(site, self.ix(c), true) {
                break;
            }
            around.push((c, true));
        }
        around.retain(|(c, _)| match self.pass_of(c, site) {
            // Bound inside the loop, the place reaches its step and no further.
            Pass::Drops => c.arms.iter().any(|a| a.role == ArmRole::Step && within(a.span)),
            Pass::Carries | Pass::Restores => within(c.span),
        });
        // An escape holds to the end of its scope (`mutation_extension`): a
        // branch inside that scope needs no join to carry it, and one would
        // carry out the kind a test gave the place in an arm, which an
        // escape never changes. A loop inside still joins: the escape
        // reaches the reads before it on the next pass round the back edge.
        around.retain(|(c, _)| site.held.is_none_or(|h| matches!(c.kind, ControlKind::Loop { .. }) || !contains(h, c.span)));
        around.sort_by_key(|(c, _)| (std::cmp::Reverse(c.span.start), c.span.end));
        // The scope what the write leaves inside each is held to: the
        // write's own, then the one around each construct that carries it
        // out.
        let mut held = scopes[site.scope.0 as usize].span;
        let mut out: Vec<Holding<'v>> = Vec::new();
        for same in around.chunk_by(|(a, _), (b, _)| a.span == b.span) {
            let written_in = held;
            for &(construct, tested) in same {
                // A branch that is wholly the test of another held for its
                // test is read past by nothing: every arm of the other
                // starts from a way out of it, and so does what follows the
                // other.
                let past_unread = construct.kind == ControlKind::Branch
                    && (!tested && only_starts == Some(self.ix(construct)) || self.starts_from(construct, site, minted));
                out.push(Holding { construct, tested, past_unread, written_in });
                if !self.is_lifted(construct) {
                    let around = scopes[reach.holding_scope(scopes, construct.span).0 as usize].span;
                    held = if contains(around, held) { around } else { held };
                }
            }
        }
        out
    }

    /// Where the arm of `c` after `a` starts.
    fn arm_after(&self, c: &Construct, a: &Arm) -> Option<Point> {
        c.arms.iter().map(|b| b.span.start).filter(|&s| s > a.span.start).min()
    }

    /// Whether branch `c` ends the arm of a branch it sits in: nothing reads
    /// past it, and the join past the other takes its ways out itself.
    fn ends_an_arm(&self, c: &'v Construct, writes: Writes<'_>) -> bool {
        let Some((k, a)) = self.ends_arm[self.ix(c)] else { return false };
        // An escape in `c` is read past it (`Writes::kindless`).
        !writes.any_past(c, self.view.constructs[k].arms[a].span) && !writes.at.escaped_in(c.span)
    }

    /// Where the arms of `c` start its place over for a write in arm `a`:
    /// `a` itself, unless it is the first, and each later one something says
    /// something of the place just before. Every other one reads what the arm
    /// before it started with. Stops at one `started` already, whose write
    /// went on from there.
    fn starts_over(&self, c: &Construct, a: &Arm, writes: Writes<'_>, started: &dyn Fn(Point) -> bool) -> Vec<Point> {
        let mut starts: Vec<Point> = c.arms.iter().map(|a| a.span.start).collect();
        starts.sort_unstable();
        starts.dedup();
        let from = starts.partition_point(|&s| s < a.span.start);
        let mut out: Vec<Point> = starts.get(from).copied().filter(|&s| from > 0 && !started(s)).into_iter().collect();
        let mut at = from + 1;
        while at < starts.len() {
            if let Some(touches) = writes.touches {
                let Some(t) = touches.first_in(starts[at - 1], c.span.end) else { break };
                at = at.max(starts.partition_point(|&s| s <= t));
            }
            match starts.get(at) {
                Some(&s) if !started(s) => out.push(s),
                _ => break,
            }
            at += 1;
        }
        out
    }

    /// The arms holding the write at `site`, innermost first, less those of
    /// branches it brings no join to: one that ends the arm around it, of
    /// whose arms none comes later, and before whose arm nothing is said of
    /// the place. A long chain is all of those but its first link.
    fn arms_joining<'s>(&'s self, site: &'s WriteSite<'_>) -> impl Iterator<Item = (&'v Construct, &'v Arm)> + 's {
        let first = self.holding_ix(site.at).find(|&i| contains(self.arm_span(i), site.written));
        std::iter::successors(first, move |&i| {
            let next = self.around[i]?;
            let Some(touches) = site.writes.touches.filter(|_| site.held.is_none() && self.joins_none[next]) else { return Some(next) };
            let construct = |i: usize| &self.view.constructs[self.arms[i].0];
            let past = self.joining[next];
            // Written past the chain's end in the arm it ends, the place
            // does not leave by the chain.
            if site.writes.any_past(construct(next), past.map_or(construct(next).span, |i| self.arm_span(i))) {
                return Some(next);
            }
            let (mut at, mut before) = (next, construct(i).span.start);
            loop {
                let Some(said) = touches.last_before(before) else { return past };
                // The innermost whose construct starts no later than that.
                for out in self.outward.iter().rev() {
                    if let Some(o) = out[at].filter(|&o| construct(o).span.start > said) {
                        at = o;
                    }
                }
                if construct(at).span.start > said {
                    let Some(o) = self.around[at] else { return past };
                    at = o;
                }
                if past.is_some_and(|p| at <= p) {
                    return past;
                }
                if self.arm_span(at).start > said {
                    return Some(at);
                }
                before = construct(at).span.start;
            }
        })
        .map(move |i| {
            let (c, a) = self.arms[i];
            (&self.view.constructs[c], &self.view.constructs[c].arms[a])
        })
    }

    /// Whether branch `c` is wholly the test of a construct held for the
    /// write in its test, whose arms all start from it.
    fn starts_from(&self, c: &'v Construct, site: &WriteSite<'_>, minted: &Minted) -> bool {
        self.tests_of(c.span).any(|k| self.starts_every_arm(&self.view.constructs[k]) && (minted.is_held(site, k, true) || self.passed_over(c, site)))
    }

    /// Whether the test `c` is all of is one [`Self::deciding_tests`] may pass
    /// over: what it finds of the place, an earlier one laid.
    fn passed_over(&self, c: &'v Construct, site: &WriteSite<'_>) -> bool {
        let own = |&i: &usize| std::ptr::eq(&self.view.constructs[self.tests[i]], c);
        let tested = c.cond.map_or(0, |t| self.tests.partition_point(|&k| self.view.constructs[k].cond.is_some_and(|s| (s.start, std::cmp::Reverse(s.end)) < (t.start, std::cmp::Reverse(t.end)))));
        site.writes.touches.is_some() && (tested..self.tests.len()).take_while(|&i| self.view.constructs[self.tests[i]].cond == c.cond).find(own).is_some_and(|i| self.links[i].next)
    }

    /// The constructs whose test is exactly `span`.
    fn tests_of(&self, span: Span) -> impl Iterator<Item = usize> + '_ {
        let test = |k: usize| self.view.constructs[k].cond.expect("only constructs with a test are listed");
        let key = |s: Span| (s.start, std::cmp::Reverse(s.end));
        let first = self.tests.partition_point(|&k| key(test(k)) < key(span));
        self.tests[first..].iter().copied().take_while(move |&k| test(k) == span)
    }
}

/// The joins minted so far, by the place each is of: many writes of a place
/// reach one construct, and each asks for the same.
#[derive(Default)]
pub struct Minted {
    joins: HashSet<(super::Place, Span, crate::model::witnesses::JoinRole)>,
    /// Each construct whose ways out a path of the place names, and whether
    /// control comes out of it with the place bound.
    ways: HashMap<(super::Place, Span, crate::model::witnesses::JoinRole), bool>,
    /// The constructs a write of the place has been carried out of, by the
    /// construct's index: for a write in its test or not, and for one held
    /// to its scope or not.
    held: HashSet<(super::Place, usize, bool, bool)>,
    /// Where an arm of a branch starts the place over.
    starts: HashSet<(super::Place, Point)>,
    /// The callables whose labelled statements join the place already.
    landed: HashSet<(super::Place, Option<usize>)>,
}

impl Minted {
    /// Whether `join` of `place` is new.
    pub fn join(&mut self, place: &super::Place, join: &BranchJoin) -> bool {
        self.joins.insert((place.clone(), join.of, join.role))
    }

    /// Whether the arm starting at `at` already starts `place` over.
    fn started(&self, place: &super::Place, at: Point) -> bool {
        self.starts.contains(&(place.clone(), at))
    }

    fn holds(&mut self, site: &WriteSite<'_>, k: usize, tested: bool) -> bool {
        self.held.insert((site.place.clone(), k, tested, site.held.is_some()))
    }

    fn is_held(&self, site: &WriteSite<'_>, k: usize, tested: bool) -> bool {
        self.held.contains(&(site.place.clone(), k, tested, site.held.is_some()))
    }
}

/// A test and the arm it sends control to, going the way `went`.
struct Decider<'v> {
    construct: &'v Construct,
    arm: &'v Arm,
    cond: Span,
    went: Option<bool>,
}

/// A construct around a write, and what is to be joined of the place there.
struct Holding<'v> {
    construct: &'v Construct,
    /// The write is in its test ([`JoinPlan::deciding_tests`]).
    tested: bool,
    /// No join is to be laid where it ends: nothing reads the place there,
    /// or it is laid already.
    past_unread: bool,
    /// The scope holding what the write leaves inside it.
    written_in: Span,
}

/// Where joins land: each as a write of its place (`Reset` and the edge to
/// the join).
///
/// A construct that ends where one inside it does (`$f or do { … }`,
/// `eval { … }`) lands its join on the same point. The outer one's paths
/// hold every path of the inner one, so it alone says what the place holds
/// there: a read takes both as facts of one point, and the inner one's
/// narrower answer would stand for the whole.
///
/// So does an assignment of the place whose value holds the construct
/// (`$x = do { $x = 5; Foo->new }`): it stores once the value is made, so
/// what the construct left is replaced where its join would land.
#[derive(Default)]
pub(super) struct Landings(Vec<Landing>);

/// A place given a whole new value: what it is made of, and where the place
/// holds it.
pub struct Stored {
    pub place: super::Place,
    pub value: Span,
    pub at: Point,
}

struct Landing {
    place: super::Place,
    of: Span,
    role: crate::model::witnesses::JoinRole,
    at: Point,
    until: Option<Point>,
}

impl Landings {
    /// `join` of `place` lands at each of its points. `held` is the end of
    /// the scope it holds to, where the place outlives that scope. It lands
    /// on the place, never on a name: at the landing the name may be an
    /// inner variable's (`for my $x (@$x)`).
    pub fn add(&mut self, place: &super::Place, join: &BranchJoin, held: Option<Point>) {
        let until = join.until.into_iter().chain(held).min();
        self.0.extend(join.lands.iter().map(|&at| Landing { place: place.clone(), of: join.of, role: join.role, at, until }));
    }

    /// The joins that stand, over what each place is `stored`.
    pub fn into_witnesses(self, stored: impl IntoIterator<Item = Stored>) -> Vec<crate::model::witnesses::Witness> {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource, JOIN_SOURCE};
        if self.0.is_empty() {
            return Vec::new();
        }
        let mut stores: HashMap<super::Place, std::collections::BTreeMap<Point, Vec<Span>>> = HashMap::new();
        for s in stored {
            stores.entry(s.place).or_default().entry(s.at).or_default().push(s.value);
        }
        // A store the construct ends with, before its join is read.
        let replaced = |l: &Landing| {
            l.of.end <= l.at
                && stores
                    .get(&l.place)
                    .is_some_and(|at| at.range(l.of.end..=l.at).any(|(_, values)| values.iter().any(|&v| contains(v, l.of))))
        };
        let mut here: HashMap<(&super::Place, Point), Vec<Span>> = HashMap::new();
        for l in &self.0 {
            here.entry((&l.place, l.at)).or_default().push(l.of);
        }
        let stands: Vec<bool> =
            self.0.iter().map(|l| !here[&(&l.place, l.at)].iter().any(|&of| of != l.of && contains(of, l.of)) && !replaced(l)).collect();
        self.0
            .into_iter()
            .zip(stands)
            .filter(|(_, stands)| *stands)
            .flat_map(|(Landing { place, of, role, at, until }, _)| {
                let read = WitnessAttachment::Place(Box::new(place.clone()));
                let join = WitnessAttachment::Join { place: Box::new(place), of, role };
                [WitnessPayload::Reset, WitnessPayload::Edge(join)].map(|payload| Witness {
                    attachment: read.clone(),
                    source: WitnessSource::Builder(JOIN_SOURCE.into()),
                    payload,
                    span: Span { start: at, end: until.unwrap_or(at) },
                })
            })
            .collect()
    }
}

/// A write to a write-once member through its own method's receiver
/// (`FileAnalysis::member_states`).
#[derive(Debug, Clone)]
pub struct MemberStore {
    /// The receiver's member: `Binding::Receiver` of the method, one
    /// `PathStep::Member`.
    pub place: super::Place,
    /// The member token written.
    pub token: Span,
    /// Where the write lands.
    pub at: Point,
    /// The expression whose whole value the write stores, where it stores
    /// one.
    pub value: Option<Span>,
}

impl super::FileAnalysis {
    /// What a write-once member holds as its class's methods run
    /// (`docs/adr/cfg-tier.md` §Write-once members): unset where the
    /// constructor starts, unless a parameter of the constructor sets it;
    /// where any other method starts, as the constructor left it; and past
    /// each write, the value written. The writes it keeps are those made in
    /// their own method's body, each with that body's scope.
    ///
    /// TODO(readonly-construction-calls): a method the constructor calls
    /// runs before the constructor ends, but starts here as an end leaves
    /// the member.
    fn member_states(
        &self,
        stores: Vec<MemberStore>,
        returns: &[Span],
    ) -> (Vec<crate::model::witnesses::Witness>, Vec<(MemberStore, super::ScopeId)>) {
        use super::{Binding, ScopeId};
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource, JOIN_SOURCE};
        let mut out = Vec::new();
        let mut kept = Vec::new();
        if stores.is_empty() {
            return (out, kept);
        }
        let mut bodies: HashMap<super::SymbolId, ScopeId> = HashMap::new();
        for s in self.scopes.iter().filter(|s| s.kind.is_callable()) {
            if let Some(m) = s.owner {
                bodies.entry(m).or_insert(s.id);
            }
        }
        let body_of = |m: super::SymbolId| bodies.get(&m).copied();
        let point = |p: Point| Span { start: p, end: p };
        let fact = |place: &super::Place, payload, span| Witness {
            attachment: WitnessAttachment::Place(Box::new(place.clone())),
            source: WitnessSource::Builder(JOIN_SOURCE.into()),
            payload,
            span,
        };
        let mut seeded: HashSet<super::Place> = HashSet::new();
        for store in stores {
            let Binding::Receiver(m) = store.place.root else { continue };
            let Some(home) = body_of(m) else { continue };
            let Some(runs_in) = self.callable_around(store.at) else { continue };
            if !contains(self.scopes[home.0 as usize].span, self.scopes[runs_in.0 as usize].span) {
                continue;
            }
            self.member_entry(&store.place, m, home, returns, &body_of, &mut seeded, &mut out);
            // A write in a body made inside the method sets the member only
            // if that body runs, so past where it is made the member may
            // hold anything.
            // TODO(readonly-closure-writes): the write reaches the member
            // only where the body is called.
            if runs_in != home {
                out.push(fact(&store.place, WitnessPayload::Reset, point(self.scopes[runs_in.0 as usize].span.end)));
                continue;
            }
            out.push(fact(&store.place, WitnessPayload::Reset, point(store.at)));
            if let Some(v) = store.value {
                out.push(fact(&store.place, WitnessPayload::Edge(WitnessAttachment::Expr(v)), point(store.at)));
            }
            kept.push((store, home));
        }
        (out, kept)
    }

    /// The state `place` (a member of method `m`'s receiver) starts `m` in:
    /// the constructor's own seed, or the constructor's end.
    fn member_entry(
        &self,
        place: &super::Place,
        m: super::SymbolId,
        home: super::ScopeId,
        returns: &[Span],
        body_of: &dyn Fn(super::SymbolId) -> Option<super::ScopeId>,
        seeded: &mut HashSet<super::Place>,
        out: &mut Vec<crate::model::witnesses::Witness>,
    ) {
        use super::{Binding, Place, SymKind};
        use crate::model::witnesses::{JoinRole, Witness, WitnessAttachment, WitnessPayload, WitnessSource, JOIN_SOURCE};
        if !seeded.insert(place.clone()) {
            return;
        }
        let sym = &self.symbols[m.0 as usize];
        let (Some(class), [super::PathStep::Member(name)]) = (sym.package.as_deref(), place.path.as_slice()) else { return };
        let Some((ctor, ctor_body)) = self
            .symbols
            .constructors_in(Some(class))
            .filter(|s| s.kind == SymKind::Method)
            .find_map(|s| Some((s.id, body_of(s.id)?)))
        else {
            return;
        };
        let fact = |att: WitnessAttachment, payload, at: Point| Witness {
            attachment: att,
            source: WitnessSource::Builder(JOIN_SOURCE.into()),
            payload,
            span: Span { start: at, end: at },
        };
        let held = Place { root: Binding::Receiver(ctor), path: place.path.clone() };
        let ctor_span = self.scopes[ctor_body.0 as usize].span;
        if seeded.insert(held.clone()) || m == ctor {
            // A promoted parameter is the member, set as the call begins.
            let promoted = self
                .symbols
                .named_in(name, Some(class))
                .filter(|s| s.kind == SymKind::Field)
                .find_map(|s| {
                    self.declared_together(s)
                        .find(|t| t.scope == ctor_body && t.kind != SymKind::HashKeyDef)
                        .map(|t| t.id)
                });
            let payload = match promoted {
                Some(twin) => WitnessPayload::Edge(WitnessAttachment::Place(Box::new(Place::variable(Binding::Lexical(twin))))),
                None => crate::model::witnesses::StatedType::null().into(),
            };
            out.push(fact(WitnessAttachment::Place(Box::new(held.clone())), payload, ctor_span.start));
        }
        // A method its language runs on an object no constructor built
        // starts from nothing the constructor says.
        if m == ctor || sym.flags.contains(super::SymbolFlags::UNCONSTRUCTED) {
            return;
        }
        let body = self.scopes[home.0 as usize].span;
        let join = WitnessAttachment::Join { place: Box::new(place.clone()), of: body, role: JoinRole::Entry };
        for payload in [WitnessPayload::Reset, WitnessPayload::Edge(join.clone())] {
            out.push(Witness { attachment: WitnessAttachment::Place(Box::new(place.clone())), source: WitnessSource::Builder(JOIN_SOURCE.into()), payload, span: body });
        }
        // The constructor ends where its body does and at each `return`
        // of its own; a throw builds no object to run a method on.
        let ends = returns
            .iter()
            .filter(|r| contains(ctor_span, **r) && self.callable_around(r.start) == Some(ctor_body))
            .map(|r| r.end)
            .chain([ctor_span.end]);
        for end in ends {
            out.push(fact(join.clone(), WitnessPayload::Edge(WitnessAttachment::Place(Box::new(held.clone()))), end));
        }
    }
}

impl super::FileAnalysis {
    /// The innermost callable scope around `at`.
    fn callable_around(&self, at: Point) -> Option<super::ScopeId> {
        let sc = self.scope_at(at)?;
        self.scope_chain(sc).into_iter().find(|s| self.scopes[s.0 as usize].kind.is_callable())
    }
}

/// A write to the place a join is of: where it lands, and the tokens
/// written, which an arm holds when the write is made in it.
#[derive(Debug, Clone, Copy)]
pub struct Written {
    pub at: Point,
    pub tokens: Span,
    /// What stands at `tokens` makes the write itself, as it ends (an `eval`
    /// setting `$@`, an `s///` its target), not something run inside it:
    /// where that is a construct, the write stands past every path out of
    /// it, for its joins too.
    pub closing: bool,
    /// It opens what the place holds and gives it no kind ([`Writes::kindless`]).
    pub escapes: bool,
}

/// Every write to one place, found by where it lands and by where it is made.
#[derive(Debug, Default)]
pub struct WrittenAt {
    /// By where each lands.
    landing: Vec<Written>,
    made: MadeAt,
    /// Of those that are escapes.
    escaped: MadeAt,
}

/// Where each write's tokens start, in order, with the first end among it
/// and the ones after it.
#[derive(Debug, Default)]
struct MadeAt(Vec<(Point, Point)>);

impl MadeAt {
    fn of<'w>(writes: impl Iterator<Item = &'w Written>) -> Self {
        let mut made: Vec<(Point, Point)> = writes.map(|w| (w.tokens.start, w.tokens.end)).collect();
        made.sort();
        for i in (1..made.len()).rev() {
            made[i - 1].1 = made[i - 1].1.min(made[i].1);
        }
        MadeAt(made)
    }

    /// Whether some write's tokens are all in `span`.
    fn any_in(&self, span: Span) -> bool {
        self.0.get(self.0.partition_point(|m| m.0 < span.start)).is_some_and(|m| m.1 <= span.end)
    }
}

impl From<Vec<Written>> for WrittenAt {
    fn from(mut landing: Vec<Written>) -> Self {
        landing.sort_by_key(|w| w.at);
        let (made, escaped) = (MadeAt::of(landing.iter()), MadeAt::of(landing.iter().filter(|w| w.escapes)));
        WrittenAt { landing, made, escaped }
    }
}

impl WrittenAt {
    const EMPTY: WrittenAt = WrittenAt { landing: Vec::new(), made: MadeAt(Vec::new()), escaped: MadeAt(Vec::new()) };

    /// The writes that land in `span`, its ends included.
    pub fn landing_in(&self, span: Span) -> &[Written] {
        let from = self.landing.partition_point(|w| w.at < span.start);
        let to = self.landing.partition_point(|w| w.at <= span.end);
        self.landing.get(from..to).unwrap_or_default()
    }

    /// Whether some write's tokens are all in `span`.
    pub fn made_in(&self, span: Span) -> bool {
        self.made.any_in(span)
    }

    /// [`Self::made_in`] of the escapes alone.
    fn escaped_in(&self, span: Span) -> bool {
        self.escaped.any_in(span)
    }
}

/// The writes a join is minted for, as its arms read them.
#[derive(Debug, Clone, Copy)]
pub struct Writes<'a> {
    /// Every write to the place the join is of.
    pub at: &'a WrittenAt,
    /// The tokens of a write that gives the place no kind (an escape opens
    /// contents only). An arm ending in an inner branch with an arm holding
    /// it comes out past that branch, not through its arms: the one holding
    /// it would carry out the kind its test gave the place there.
    pub kindless: Option<Span>,
    /// What touches the place, which finds the ways out that need no look.
    /// `None` lists every way out by itself.
    pub touches: Option<&'a super::Touches<'a>>,
}

impl Written {
    /// Whether `k` ends with what makes the write: it is `k` itself, or
    /// holds `k` as its last part (an `eval`'s block).
    fn ends(&self, k: &Construct) -> bool {
        self.closing && self.at == k.span.end && contains(self.tokens, k.span)
    }
}

impl<'a> Writes<'a> {
    /// Whether what stands past `c` is a write of its own, not a join of
    /// its paths.
    pub fn opened_by(&self, c: &Construct) -> bool {
        self.at.landing_in(at_point(c.span.end)).iter().any(|w| w.ends(c))
    }

    pub const NONE: Writes<'static> = Writes { at: &WrittenAt::EMPTY, kindless: None, touches: None };

    #[cfg(test)]
    pub fn of(at: &'a WrittenAt) -> Self {
        Writes { at, kindless: None, touches: None }
    }

    /// Whether what stands around `k` in `around`, or `k` itself as it ends
    /// (an `eval` setting `$@`), writes once `k` is done.
    fn any_past(&self, k: &Construct, around: Span) -> bool {
        let inside = |w: &Written| contains(k.span, w.tokens) && !w.ends(k);
        self.at.landing_in(Span { start: k.tail, end: around.end }).iter().any(|w| !inside(w))
    }
}

/// A write as `JoinPlan::write_joins` places it among the constructs around
/// it.
pub struct WriteSite<'p> {
    pub place: &'p super::Place,
    pub at: Point,
    /// The scope the write is made in.
    pub scope: super::ScopeId,
    /// The scope the written place lives in.
    pub home: super::ScopeId,
    /// Where the place is bound, for one no path before it can read.
    pub bound_from: Option<Point>,
    /// Where the place is declared: a loop that binds it afresh on each pass
    /// carries nothing of the last one.
    pub born: Option<Point>,
    /// The tokens written: an arm ending inside them is part of the value.
    pub written: Span,
    /// Every write to the place, where it lands: the paths a body may
    /// unwind from (`JoinPlan::try_joins`).
    pub writes: Writes<'p>,
    /// The scope an escape holds to, for a write that is one.
    pub held: Option<Span>,
    /// Whether a construct binds the place for its passes and leaves it
    /// holding what it held before.
    pub localizes: &'p dyn Fn(&Construct) -> bool,
}

/// What a loop's pass does with the value a place holds as the pass ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// The next pass, and what follows the loop, go on from it.
    Carries,
    /// The loop binds the place for its passes (a `foreach` its `$_`) and
    /// leaves it holding what it held before.
    Restores,
    /// The binding ends with the pass (`while (my $x = …)`).
    Drops,
}

/// A write `FileAnalysis::lay_untraced_writes` laid on a stored variable.
#[derive(Debug, Clone)]
pub struct UntracedWrite {
    pub place: super::Place,
    /// The name the write joins under, for a variable a name binds; a
    /// static member is named through its class.
    pub name: Option<String>,
    pub scope: super::ScopeId,
    /// What the write stands for: the callable's body, or the call.
    pub of: Span,
    pub lands: Point,
}

impl super::FileAnalysis {
    /// A stored variable (`Symbol::is_stored`) holds what it held or
    /// anything past the entry of each callable that reads it and past each
    /// call there (`untraced_points`); a write the callable follows still
    /// replaces what came before. Each write is laid as a weak one: a
    /// `Writes` join of the value as it stood and the top. A pack has no
    /// list of calls known to write nothing, so every call is untraced; the
    /// file's top level, which runs once from the top before anything that
    /// loads the file can reach in, keeps what it writes past its calls
    /// (every `c()` and `print()` would open it otherwise).
    // TODO(pack-pure-calls): once a pack states which calls write nothing,
    // the top level opens past the rest, as Perl's does.
    // TODO(closed-stored-reads): a stored variable stays closed past these
    // points once the whole program vouches for every file naming it.
    pub(crate) fn lay_untraced_writes(&mut self, bodies: &[CallableBody]) -> Vec<UntracedWrite> {
        use super::{Binding, Place};
        use crate::model::witnesses::{JoinRole, Witness, WitnessAttachment as WA, WitnessPayload as WP, WitnessSource};
        let stored: HashSet<super::SymbolId> = self.symbols().every().filter(|s| self.is_stored(s)).map(|s| s.id).collect();
        if stored.is_empty() {
            return Vec::new();
        }
        let readable: Vec<Span> = bodies.iter().filter(|b| b.readable).map(|b| b.span).collect();
        let body_of = |s: Span| readable.iter().copied().filter(|b| contains(*b, s)).min_by_key(|b| (std::cmp::Reverse(b.start), b.end));
        let key = |s: Span| ((s.start.row, s.start.column), (s.end.row, s.end.column));
        let mut reads: std::collections::BTreeSet<(super::SymbolId, ((usize, usize), (usize, usize)))> = Default::default();
        let mut calls: Vec<(Span, Span)> = Vec::new();
        let top: WP = crate::model::witnesses::StatedType::unknown().into();
        let source = || WitnessSource::Builder("untraced_write".into());
        let mut minted: Vec<Witness> = Vec::new();
        for w in self.witnesses.all() {
            if let (WA::Expr(at), WP::Invoke { .. }) = (&w.attachment, &w.payload) {
                if let Some(body) = body_of(*at) {
                    calls.push((*at, body));
                }
            }
        }
        for r in self.refs().every() {
            if !matches!(r.kind, super::RefKind::Variable | super::RefKind::ContainerAccess) || !matches!(r.access, super::AccessKind::Read) {
                continue;
            }
            if let (Some(sid), Some(body)) = (r.resolved_symbol(), body_of(r.span)) {
                if stored.contains(&sid) {
                    reads.insert((sid, key(body)));
                }
            }
        }
        calls.sort_by_key(|(c, _)| key(*c));
        calls.dedup();
        // The traced writes to each stored variable, with the right side
        // each stores: a call there runs before the store lands, so the
        // store replaces whatever the call did.
        let mut traced: HashMap<super::SymbolId, Vec<(Point, Span)>> = HashMap::new();
        for fe in &self.flow_edges {
            if let (Binding::Lexical(sid), _) = self.variable_binding_of(&fe.target_name, fe.target_at, fe.target_scope) {
                if stored.contains(&sid) {
                    traced.entry(sid).or_default().push((fe.target_at, fe.source));
                }
            }
        }
        let mut laid: Vec<UntracedWrite> = Vec::new();
        for (sid, (bs, be)) in reads {
            let body = Span { start: Point::new(bs.0, bs.1), end: Point::new(be.0, be.1) };
            let sym = &self.symbols[sid.0 as usize];
            let written: Vec<Point> =
                traced.get(&sid).into_iter().flatten().map(|(at, _)| *at).filter(|at| contains(body, Span { start: *at, end: *at })).collect();
            let own: Vec<(Span, Span)> = calls
                .iter()
                .filter(|&&(c, b)| b == body && !traced.get(&sid).is_some_and(|ws| ws.iter().any(|(_, right)| contains(*right, c))))
                .map(|&(c, _)| (c, self.scope_at(c.start).map_or(body, |s| self.scopes[s.0 as usize].span)))
                .collect();
            // The entry is read where the callable is named, ahead of its
            // body: a read where the write lands would read the write itself.
            let named = self.callable_named_at(body);
            // A write in the body the variable is bound in (a static local)
            // stands where it lands, as any write there does; one in a body
            // the variable is bound outside holds over the rest of it.
            let ranged = !contains(body, sym.span);
            let place = Place::variable(Binding::Lexical(sid));
            let whole = WA::Place(Box::new(place.clone()));
            for at in untraced_points(named.map(|_| body), &own, &written) {
                // A local that keeps its value starts each run where it is
                // bound, not where the body does ([`kept_joins`]).
                if at == UntracedAt::Entry && !ranged && sym.keeps_its_value() {
                    continue;
                }
                // The entry's join is named by an empty span where the body
                // starts: the body's own span names the join of its writes.
                let (of, read, lands) = match at {
                    UntracedAt::Entry => (Span { start: body.start, end: body.start }, named.unwrap_or(body.start), body.start),
                    UntracedAt::Site(k) => (own[k].0, own[k].0.start, own[k].0.end),
                };
                if read >= lands {
                    continue;
                }
                let join = WA::Join { place: Box::new(place.clone()), of, role: JoinRole::Writes };
                let point = |p: Point| Span { start: p, end: p };
                let stands = Span { start: lands, end: if ranged { body.end } else { lands } };
                for (attachment, payload, span) in [
                    (join.clone(), WP::Edge(whole.clone()), point(read)),
                    (join.clone(), top.clone(), point(lands)),
                    (whole.clone(), WP::Reset, stands),
                    (whole.clone(), WP::Edge(join), stands),
                ] {
                    minted.push(Witness { attachment, source: source(), payload, span });
                }
                let scope = self.scope_at(lands).unwrap_or(sym.scope);
                let name = (sym.kind == super::SymKind::Variable).then(|| sym.name.clone());
                laid.push(UntracedWrite { place: place.clone(), name, scope, of, lands });
            }
        }
        for w in minted {
            self.witnesses.push(w);
        }
        laid
    }

    /// A member is read through its object or its class, by code that runs
    /// after whatever else names it, so a read of it takes what the writes
    /// seen here leave, or anything: each member an assignment may store to
    /// takes one more write, of the top. A constant is set where it is
    /// declared, an instance member with a declared type holds what the
    /// declaration says whoever writes it, and a private one is written by
    /// its own class, in this file.
    // TODO(closed-stored-reads): a member reads closed once the whole
    // program vouches for every file naming its class.
    pub(crate) fn lay_unseen_member_writes(&mut self) {
        use super::{Binding, SymbolFlags};
        use crate::model::witnesses::{MemberAspect, Witness, WitnessAttachment as WA, WitnessPayload as WP, WitnessSource};
        let spaces = self.member_spaces();
        let holds = crate::model::conventions::conventions_of(&self.language).variable_holds;
        let mut stored: HashMap<WA, Span> = HashMap::new();
        for w in self.witnesses.all() {
            let WA::Member { aspect: MemberAspect::Holds, .. } = &w.attachment else { continue };
            let WP::Edge(from) = &w.payload else { continue };
            let written = match from {
                WA::Place(p) => match p.root {
                    Binding::Lexical(sid) if p.path.is_empty() => {
                        let sym = self.symbol(sid);
                        self.is_stored(sym)
                            || (!sym.flags.intersects(SymbolFlags::CONSTANT | SymbolFlags::PRIVATE) && self.witnesses.bounds_of(from).next().is_none())
                    }
                    _ => false,
                },
                _ => true,
            };
            if written && w.attachment.is_stored_place(&spaces, holds) {
                stored.entry(w.attachment.clone()).or_insert(w.span);
            }
        }
        let mut stored: Vec<(WA, Span)> = stored.into_iter().collect();
        stored.sort_by_key(|(at, span)| ((span.start.row, span.start.column), format!("{at:?}")));
        for (attachment, span) in stored {
            let payload = crate::model::witnesses::StatedType::unknown().into();
            self.witnesses.push(Witness { attachment, source: WitnessSource::Builder("unseen_write".into()), payload, span });
        }
    }

    /// Where the callable whose body is `body` is named: ahead of the body.
    fn callable_named_at(&self, body: Span) -> Option<Point> {
        let sid = self.callable_of_body(body)?;
        let at = self.symbols[sid.0 as usize].span.start;
        (at < body.start).then_some(at)
    }

    /// The callable whose body `body` is: the narrowest callable scope
    /// holding it that names its owner.
    fn callable_of_body(&self, body: Span) -> Option<super::SymbolId> {
        self.scopes.around(body.start).find(|s| s.kind.is_callable() && contains(s.span, body))?.owner
    }
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod tests;

