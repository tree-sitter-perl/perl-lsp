use super::*;
use crate::model::witnesses::JoinRole;

fn sp(a: (usize, usize), b: (usize, usize)) -> Span {
    Span { start: Point::new(a.0, a.1), end: Point::new(b.0, b.1) }
}

fn branch(span: Span, cond: Span, arms: &[(Span, bool)]) -> Construct {
    Construct {
        span,
        tail: span.end,
        kind: ControlKind::Branch,
        cond: Some(cond),
        cond_tail: Some(cond.end),
        until: false,
        iterates: None,
        arms: arms.iter().map(|&(span, holds)| Arm { span, role: ArmRole::When(holds), tail: span.end }).collect(),
        label: None,
    }
}

fn after(plan: &JoinPlan<'_>, c: &Construct) -> Vec<JoinArm> {
    let joins = plan.branch_joins(c, None, sp((0, 0), (99, 0)), c.span, Writes::NONE, false);
    joins.into_iter().find(|j| j.role == JoinRole::After).expect("a join past it").arms
}

/// `if (c) { … return } else { … }`: the then arm leaves, so only the
/// else comes out.
#[test]
fn an_arm_holding_a_leave_is_no_arm_of_the_join() {
    let then = sp((0, 8), (0, 20));
    let els = sp((0, 26), (0, 30));
    let view = ControlView {
        constructs: vec![branch(sp((0, 0), (0, 30)), sp((0, 4), (0, 5)), &[(then, true), (els, false)])],
        labels: Vec::new(),
        leaves: vec![Leave { span: sp((0, 10), (0, 16)), kind: LeaveKind::Return, target: LeaveTarget::Nearest }],
        gates: Vec::new(),
        bodies: Vec::new(),
        returns: Vec::new(),
        raises: Vec::new(),
    };
    let plan = JoinPlan::new(&view);
    assert!(plan.drops_a_path(&view.constructs[0]));
    assert_eq!(after(&plan, &view.constructs[0]), vec![JoinArm { at: els.end, arm: Some(els), untaken: None, from: None, gates: Vec::new(), mute: false }]);
}

/// A leave under a nested branch's arm leaves that arm, not the outer one,
/// unless the nested branch leaves both ways.
#[test]
fn a_nested_branch_leaves_its_arm_only_when_every_way_leaves() {
    let outer_then = sp((0, 8), (0, 60));
    let inner = sp((0, 10), (0, 58));
    let (it, ie) = (sp((0, 20), (0, 30)), sp((0, 40), (0, 50)));
    let mk = |leaves: Vec<Leave>| ControlView {
        constructs: vec![
            branch(sp((0, 0), (0, 60)), sp((0, 4), (0, 5)), &[(outer_then, true)]),
            branch(inner, sp((0, 14), (0, 15)), &[(it, true), (ie, false)]),
        ],
        leaves,
        labels: Vec::new(),
        gates: Vec::new(),
        bodies: Vec::new(),
        returns: Vec::new(),
        raises: Vec::new(),
    };
    let one = mk(vec![Leave { span: sp((0, 22), (0, 28)), kind: LeaveKind::Return, target: LeaveTarget::Nearest }]);
    let plan = JoinPlan::new(&one);
    assert!(!plan.drops_a_path(&one.constructs[0]), "the inner else still comes out");
    let both = mk(vec![
        Leave { span: sp((0, 22), (0, 28)), kind: LeaveKind::Return, target: LeaveTarget::Nearest },
        Leave { span: sp((0, 42), (0, 48)), kind: LeaveKind::Throw, target: LeaveTarget::Nearest },
    ]);
    let plan = JoinPlan::new(&both);
    assert!(plan.drops_a_path(&both.constructs[0]));
    let arms = after(&plan, &both.constructs[0]);
    assert_eq!(arms.len(), 1, "only the untaken path comes out: {arms:?}");
    assert_eq!(arms[0].untaken, Some(Untaken { of: both.constructs[0].span, tested: Point::new(0, 5) }));
}

fn looped(span: Span, cond: Option<Span>, body: Span, label: Option<u32>) -> Construct {
    Construct { span, tail: span.end, kind: ControlKind::Loop { once: false, catches: Catches::Both }, cond, cond_tail: cond.map(|c| c.end), until: false, iterates: None, arms: vec![Arm { span: body, role: ArmRole::Body, tail: body.end }], label }
}

fn joined(plan: &JoinPlan<'_>, c: &Construct, role: JoinRole) -> Vec<Point> {
    let joins = plan.loop_joins(c, None, Writes::NONE, false);
    joins.into_iter().find(|j| j.role == role).map_or_else(Vec::new, |j| j.arms.into_iter().map(|a| a.at).collect())
}

/// `while (c) { switch { break; continue; } break; }`: a `break` inside a
/// `switch` leaves the `switch`, a `continue` there the loop; the loop's
/// own `break` is its exit, and leaves its body.
#[test]
fn a_jump_leaves_the_construct_it_can_leave() {
    let lp = looped(sp((0, 0), (0, 100)), Some(sp((0, 6), (0, 7))), sp((0, 9), (0, 100)), None);
    let switch = Construct { span: sp((0, 10), (0, 40)), tail: sp((0, 10), (0, 40)).end, kind: ControlKind::Block { catches: Catches::Break }, cond: None, cond_tail: None, until: false, iterates: None, arms: Vec::new(), label: None };
    let jump = |at: usize, kind| Leave { span: sp((0, at), (0, at + 6)), kind, target: LeaveTarget::Nearest };
    let view = ControlView {
        constructs: vec![lp, switch],
        leaves: vec![jump(20, LeaveKind::Break), jump(30, LeaveKind::Continue), jump(50, LeaveKind::Break)],
        labels: Vec::new(),
        gates: Vec::new(),
        bodies: Vec::new(),
        returns: Vec::new(),
        raises: Vec::new(),
    };
    let plan = JoinPlan::new(&view);
    let c = &view.constructs[0];
    assert_eq!(joined(&plan, c, JoinRole::Head), vec![Point::new(0, 5), Point::new(0, 30)], "the entry and the `continue`; the body never ends");
    assert_eq!(joined(&plan, c, JoinRole::Exit), vec![Point::new(0, 7), Point::new(0, 50)], "where the test failed, and the loop's own `break`");
}

/// A named jump leaves the loop carrying the name, a counted one the n-th
/// around it; one naming nothing around it falls through, as modelled.
#[test]
fn a_named_or_counted_jump_leaves_the_loop_it_names() {
    let outer = looped(sp((0, 0), (0, 100)), None, sp((0, 10), (0, 100)), Some(0));
    let inner = looped(sp((0, 20), (0, 90)), None, sp((0, 30), (0, 90)), None);
    let jump = |at: usize, target| Leave { span: sp((0, at), (0, at + 6)), kind: LeaveKind::Break, target };
    let view = ControlView {
        constructs: vec![outer, inner],
        leaves: vec![jump(40, LeaveTarget::Label(0)), jump(60, LeaveTarget::Levels(2)), jump(70, LeaveTarget::Label(1))],
        labels: vec!["OUTER".into(), "NONE".into()],
        gates: Vec::new(),
        bodies: Vec::new(),
        returns: Vec::new(),
        raises: Vec::new(),
    };
    let plan = JoinPlan::new(&view);
    let exits = joined(&plan, &view.constructs[0], JoinRole::Exit);
    assert_eq!(exits, vec![Point::new(0, 10), Point::new(0, 40), Point::new(0, 60)], "the head, then both jumps aimed at it");
    let inner_exits = joined(&plan, &view.constructs[1], JoinRole::Exit);
    assert_eq!(inner_exits, vec![Point::new(0, 30)], "none aims at the inner loop");
}

/// `for (…) { x = a || return }` against `for (…) { c or x = 1 }`: each
/// branch ends where the body does and where the write lands. The first
/// is the value written, so every path out of it runs past the write and
/// the pass ends there; the second holds the write in an arm, so the path
/// around that arm ends the pass as the test left it.
#[test]
fn a_write_past_the_branch_that_ends_a_body_ends_the_pass() {
    let body = sp((0, 10), (0, 40));
    let end = Point::new(0, 38);
    let lp = Construct { span: sp((0, 0), (0, 40)), tail: end, kind: ControlKind::Loop { once: false, catches: Catches::Both }, cond: None, cond_tail: None, until: false, iterates: None, arms: vec![Arm { span: body, role: ArmRole::Body, tail: end }], label: None };
    let view = |inner: Construct, leaves: Vec<Leave>| ControlView {
        constructs: vec![lp.clone(), inner],
        leaves,
        labels: Vec::new(),
        gates: Vec::new(),
        bodies: Vec::new(),
        returns: Vec::new(),
        raises: Vec::new(),
    };
    let head = |v: &ControlView, tokens: Span| {
        let plan = JoinPlan::new(v);
        let joins = plan.loop_joins(&v.constructs[0], None, Writes::of(&WrittenAt::from(vec![Written { at: end, tokens, opens: false }])), false);
        let arms = joins.into_iter().find(|j| j.role == JoinRole::Head).expect("a head").arms;
        let arms = plan.spelled_out(arms, Writes::of(&WrittenAt::from(vec![Written { at: end, tokens, opens: false }])));
        let mut at: Vec<Point> = arms.into_iter().map(|a| a.at).collect();
        at.sort();
        at
    };
    let entry = Point::new(0, 9);

    let value = sp((0, 16), (0, 38));
    let leaving = sp((0, 32), (0, 38));
    let written = view(
        branch(value, sp((0, 16), (0, 28)), &[(leaving, false)]),
        vec![Leave { span: leaving, kind: LeaveKind::Return, target: LeaveTarget::Nearest }],
    );
    assert_eq!(head(&written, sp((0, 12), (0, 38))), vec![entry, end], "the pass ends at the write");

    let assign = sp((0, 20), (0, 38));
    let around = view(branch(sp((0, 12), (0, 38)), sp((0, 12), (0, 14)), &[(assign, false)]), Vec::new());
    assert_eq!(head(&around, assign), vec![entry, Point::new(0, 14), end], "the test holding skips the write");
}

/// `a && b && c && …`: past the whole, control came by its last term, or by a
/// way out of the test before it that never reached the term, which the join
/// names. However long the test, no join spells the ways of the links inside.
#[test]
fn a_join_names_the_ways_of_the_test_before_it() {
    let term = |i: usize| sp((0, 10 * i), (0, 10 * i + 5));
    let upto = |i: usize| sp((0, 0), (0, 10 * i + 5));
    let paths = |terms: usize| {
        let view = ControlView {
            constructs: (1..terms).map(|i| branch(upto(i), upto(i - 1), &[(term(i), true)])).collect(),
            labels: Vec::new(),
            leaves: Vec::new(),
            gates: Vec::new(),
            bodies: Vec::new(),
            returns: Vec::new(),
            raises: Vec::new(),
        };
        let plan = JoinPlan::new(&view);
        let whole = view.constructs.last().expect("two terms or more");
        after(&plan, whole).iter().map(|p| (p.at, p.from.is_some())).collect::<Vec<_>>()
    };
    assert_eq!(paths(4), vec![(term(2).end, true), (term(3).end, false)]);
}

/// A write is found by where it lands and by the code its tokens are in,
/// whichever order the writes were met in.
#[test]
fn a_places_writes_are_found_by_where_they_are() {
    let write = |at: usize, from: usize, to: usize| Written { at: Point::new(0, at), tokens: sp((0, from), (0, to)), opens: false };
    let writes = WrittenAt::from(vec![write(90, 5, 80), write(20, 10, 12), write(50, 40, 42)]);
    let landing = |from: usize, to: usize| writes.landing_in(sp((0, from), (0, to))).iter().map(|w| w.at.column).collect::<Vec<_>>();
    assert_eq!(landing(20, 50), [20, 50], "both ends count");
    assert!(landing(21, 49).is_empty());
    assert!(landing(60, 10).is_empty(), "a region that ends before it starts");
    assert!(writes.made_in(sp((0, 8), (0, 15))));
    assert!(writes.made_in(sp((0, 4), (0, 15))), "the first write to start is not the one inside");
    assert!(!writes.made_in(sp((0, 13), (0, 41))), "the second write runs past it");
}
