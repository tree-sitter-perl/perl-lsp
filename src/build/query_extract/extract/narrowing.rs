//! `@narrow.*`, `@move.*` and the region captures: guard narrowing over
//! the arms a condition decides, and `std::move` sites for the use-after-move
//! check.

use super::*;
use crate::model::witnesses::{Holds, ValueTest, WitnessAttachment, WitnessPayload};
use crate::solver::graph::{KindTest, Kinds};
use std::collections::HashMap;

/// A guard subject as the walk reaches it. The narrowing attaches in the
/// guard's scope, like the Perl walker's, and the declared type resolves up
/// the guard's own scope chain, both known only while the walk is there.
/// The arm can precede the guard in source (`a if isinstance(x, T) else
/// b`), so the join waits for `finish`.
struct Subject {
    mid: usize,
    name: String,
    /// The scope the guard sits in.
    scope: ScopeId,
    /// The subject's declared type text.
    annot: Option<String>,
    /// The type the guard tests for: a spelling no type is read from names
    /// a class.
    tested: Option<Written>,
}

#[derive(Default)]
pub(super) struct State {
    narrow_subjects: Vec<Subject>,
    /// (var name, declaring scope) → its declared-type text, joined per
    /// declaration match. Feeds the token-less optional-engagement narrowing
    /// (`if (opt)`): the guard names no type, so the refinement reads the
    /// subject's declared `std::optional<T>`. Keyed by SCOPE (not bare name), so
    /// two functions each declaring an `opt` of a DIFFERENT `optional<T>` peel
    /// the right inner type — resolved by the guard's scope chain at consumption.
    /// Written by the flow family, where a declaration's scope is known.
    pub(super) annot_text_by_var: HashMap<(String, ScopeId), String>,
    /// `std::move(x)` calls that run, in source order, with the scope each
    /// sits in: (match, call span, scope).
    move_calls: Vec<(usize, Span, ScopeId)>,
}

pub(super) fn handle(st: &mut ExtractState, e: &Event) {
    match e.cap {
        // Parameter-list spans: the use-after-move check reads these to tell
        // a moved parameter (not flagged) from a moved local.
        Capture::ParamRegion => st.out.param_regions.push(e.span()),
        Capture::Narrow(NarrowCap::Var) => {
            let subject = (st.pack.shape_name)(&e.text);
            let tested = st.adorned.in_match(e.match_id, Capture::Narrow(NarrowCap::Type)).map(|t| {
                Written::read(st.pack, &t.text, || super::scopes::enclosing_class(st).map(str::to_string))
                    .unwrap_or_else(|| Written { ty: WrittenType::Says(StatedType::class(t.text.as_ref() as &str)), home: None })
            });
            let n = &mut st.narrowing;
            // Innermost declaration first, so a same-named var in a sibling
            // function never supplies the declared type.
            let annot = st
                .scope_stack
                .iter()
                .rev()
                .find_map(|&(_, sid)| n.annot_text_by_var.get(&(subject.clone(), sid)).cloned());
            n.narrow_subjects.push(Subject { mid: e.match_id, name: subject, scope: st.cur_scope, annot, tested });
        }
        Capture::Move(MoveCap::Call) => {
            // Drop moves inside an unevaluated operand
            // (`noexcept(...)`/`sizeof(...)`/`decltype(...)`) — they never
            // execute, so nothing is moved-from (rule #10: the property is
            // "does this move run", asked of the region, not a shape-branch
            // downstream).
            let ad = st.adorned;
            if !ad.around(e).any(|a| ad.events()[a].cap == Capture::Unevaluated) {
                st.narrowing.move_calls.push((e.match_id, e.span(), st.cur_scope));
            }
        }
        _ => {}
    }
}

/// What an atom proves of its subject.
enum Atom {
    /// The subject is this type where the atom holds, which it does of
    /// values of these kinds alone.
    Is(StatedType, Kinds),
    /// The subject's value is of the kinds the test tells of.
    Kind(KindTest),
    Set,
    Unset,
    Truthy,
}

/// What the subject is over a region an atom decides.
enum Proof {
    /// This type, whatever came in.
    Is(StatedType),
    /// The value it held at the test, without its null. Only the query
    /// knows that value, so the region carries a projection of it.
    Defined,
    /// Those of the values it held at the test that come out of it so.
    Tested(KindTest),
}

impl Atom {
    /// What the subject is where the atom evaluates to `holds`. "Not a
    /// Foo" names no type, so a failed `is` proves nothing.
    fn proves(&self, holds: bool) -> Option<Proof> {
        match (self, holds) {
            (Atom::Is(t, _), true) => Some(Proof::Is(t.clone())),
            (Atom::Kind(test), held) => Some(Proof::Tested(KindTest { held, ..*test })),
            (Atom::Set, false) | (Atom::Unset, true) => Some(Proof::Is(StatedType::null())),
            (Atom::Set, true) | (Atom::Unset, false) | (Atom::Truthy, true) => Some(Proof::Defined),
            (Atom::Is(..) | Atom::Truthy, false) => None,
        }
    }

    /// What the subject's value must be for the atom to evaluate to `holds`,
    /// where that rules any value out.
    fn needs(&self, holds: bool) -> Option<KindTest> {
        match (self, holds) {
            (Atom::Is(_, passes), true) => Some(KindTest { passes: *passes, surely: Kinds::empty(), held: true }),
            (Atom::Kind(test), held) => Some(KindTest { held, ..*test }),
            (Atom::Set, held) => Some(KindTest::set(held)),
            (Atom::Unset, held) => Some(KindTest::set(!held)),
            (Atom::Truthy, true) => Some(KindTest::set(true)),
            (Atom::Is(..) | Atom::Truthy, false) => None,
        }
    }
}

/// A logical step between an atom and a condition above it.
#[derive(Clone, Copy)]
enum Connective {
    Not,
    And,
    Or,
    Group,
}

fn connective(e: &Event) -> Option<Connective> {
    match e.cap {
        Capture::Narrow(NarrowCap::Not) => Some(Connective::Not),
        Capture::Narrow(NarrowCap::And) => Some(Connective::And),
        Capture::Narrow(NarrowCap::Or) => Some(Connective::Or),
        Capture::Narrow(NarrowCap::Group) => Some(Connective::Group),
        _ => None,
    }
}

impl Connective {
    /// What the connective's own value must be for it to fix this operand
    /// at `holds`: `A && B` holding fixes both sides, `A || B` failing fixes
    /// both, and the other two outcomes fix neither side alone.
    fn fixing(self, holds: bool) -> Option<bool> {
        match self {
            Connective::Not => Some(!holds),
            Connective::And => holds.then_some(true),
            Connective::Or => (!holds).then_some(false),
            Connective::Group => Some(holds),
        }
    }
}

/// The chains whose clauses the grammar puts side by side (`if … elif …
/// else`), read as the nested branches they are: a branch reaches from its
/// own clause to the chain's end, and where its test fails the rest of the
/// chain runs, the branch the next clause is or the last clause's body.
#[derive(Default)]
struct Chains {
    /// By a branch's clause: what runs where its test fails.
    failing: HashMap<crate::cst::NodeId, Rest>,
    /// Where the chain a later clause is in ends.
    ends: HashMap<crate::cst::NodeId, Point>,
    /// The branch a later clause's match is about: the clause's own, or
    /// for the last body the branch before it.
    stated_by: HashMap<crate::cst::NodeId, crate::cst::NodeId>,
}

/// What a chain runs past one of its tests.
#[derive(Clone, Copy)]
enum Rest {
    /// The branch this clause is, over the rest of the chain.
    Branch(crate::cst::NodeId, Span),
    /// The last clause's body: its `@ctl.else` event.
    Body(usize),
}

impl Chains {
    fn of(ad: &Adorned<'_, '_>) -> Self {
        let mut chains = Chains::default();
        // The clause before, by chain: clauses are met in source order.
        let mut last: HashMap<crate::cst::NodeId, crate::cst::NodeId> = HashMap::new();
        let mut later: Vec<&Event> = ad.events().iter().filter(|e| e.cap == Capture::Ctl(CtlCap::BranchLater)).collect();
        later.sort_by_key(|e| e.site);
        for e in later {
            let Some(chain) = ad.tree.node(e.site).parent_raw() else { continue };
            let end = chain.ts().end_position();
            let rest = match ad.in_match_ix(e.match_id, Capture::Ctl(CtlCap::Else)) {
                Some(body) => Rest::Body(body),
                None => Rest::Branch(e.site, Span { start: e.start, end }),
            };
            chains.ends.insert(e.site, end);
            let chain = chain.site().id();
            let before = last.insert(chain, e.site).unwrap_or(chain);
            chains.stated_by.insert(e.site, if matches!(rest, Rest::Body(_)) { before } else { e.site });
            chains.failing.insert(before, rest);
        }
        chains
    }

    /// The code the branch `e` names spans.
    fn span(&self, e: &Event) -> Span {
        Span { start: e.start, end: self.ends.get(&e.site).copied().unwrap_or(e.end) }
    }

    /// The branch a match of the control document is about.
    fn branch<'e>(ad: &'e Adorned<'_, '_>, mid: usize) -> Option<&'e Event<'e>> {
        [CtlCap::Branch, CtlCap::BranchLater].into_iter().find_map(|k| ad.in_match(mid, Capture::Ctl(k)))
    }

    /// The regions the condition of match `mid` decides, each with whether
    /// it holds there.
    fn positions(&self, ad: &Adorned<'_, '_>, mid: usize) -> Vec<(Span, bool)> {
        let own = ad.of_match(mid).filter_map(|e| match e.cap {
            Capture::Ctl(CtlCap::Then) => Some((e.span(), true)),
            Capture::Ctl(CtlCap::Else) => Some((e.span(), false)),
            _ => None,
        });
        // An `if` states its test beside its own body, in one match.
        let tests_a_body = ad.in_match(mid, Capture::Ctl(CtlCap::Then)).is_some();
        let rest = Self::branch(ad, mid).filter(|_| tests_a_body).and_then(|b| self.failing.get(&b.site)).map(|rest| match *rest {
            Rest::Branch(_, span) => (span, false),
            Rest::Body(ix) => (ad.events()[ix].span(), false),
        });
        own.chain(rest).collect()
    }
}

/// Code that runs only where a node of a condition has one value.
#[derive(Clone, Copy)]
struct Decided {
    /// The construct that decides it.
    of: Span,
    /// Where its test ends.
    tested: Point,
    /// The code, or none where the construct runs no arm there.
    arm: Option<Span>,
}

/// Everything that runs only where a node of a condition has one value. The
/// operands a chain of tests still tries are one region, however many are
/// left (`$a && $b && $c && …`: past `$a`, all of the rest), so a test
/// states what it proves of them once.
#[derive(Clone, Default)]
struct Known {
    /// From the next operand tried to where the chain ends.
    rest: Option<Decided>,
    /// What the whole condition decides, and the ways past a connective that
    /// run none of its operands.
    past: std::rc::Rc<[Decided]>,
}

/// What each node of the file's conditions decides, by the value it has.
/// Every test asks here, and a node's answer is made once, from its
/// parent's: a chain of tests is climbed once for all of them.
struct Conditions<'x, 'a, 't> {
    ad: &'x Adorned<'a, 't>,
    chains: &'x Chains,
    constructs: HashMap<Span, &'x crate::model::file_analysis::Construct>,
    known: HashMap<(crate::cst::NodeId, bool), Known>,
}

impl<'x, 'a, 't> Conditions<'x, 'a, 't> {
    fn of(ad: &'x Adorned<'a, 't>, chains: &'x Chains, view: &'x crate::model::file_analysis::ControlView) -> Self {
        use crate::model::file_analysis::ControlKind;
        let mut constructs = HashMap::new();
        // A loop that tests before its first pass is left where a test
        // fails; one that runs once first is left past a pass, which its
        // test decides nothing about on entry.
        for c in view.constructs.iter().filter(|c| matches!(c.kind, ControlKind::Branch | ControlKind::Loop { once: false, .. })) {
            constructs.entry(c.span).or_insert(c);
        }
        Conditions { ad, chains, constructs, known: HashMap::new() }
    }

    fn connective(&self, site: crate::cst::NodeId) -> Option<Connective> {
        self.ad.tags.on(site).find_map(|ix| connective(&self.ad.events()[ix]))
    }

    /// What runs only where the test at `site` evaluates to `holds`. A test under any
    /// other node than a connective (an argument of a call) is no part of
    /// the condition around that node.
    fn known(&mut self, site: crate::cst::NodeId, holds: bool) -> Known {
        let mut below = Vec::new();
        let (mut site, mut holds) = (site, holds);
        let mut known = loop {
            if let Some(known) = self.known.get(&(site, holds)) {
                break known.clone();
            }
            below.push((site, holds));
            let up = self.ad.tree.node(site).enclosing_sites().next().map(|up| up.id());
            match up.and_then(|up| Some((up, self.connective(up)?.fixing(holds)?))) {
                Some(above) => (site, holds) = above,
                None => break Known::default(),
            }
        };
        for at in below.into_iter().rev() {
            known = self.with_own(at.0, at.1, known);
            self.known.insert(at, known.clone());
        }
        known
    }

    /// The nearest connective above the test at `site` that one operand
    /// decides alone (`A || B` holds where either does), over what `holds`
    /// at the test makes of the operand it is in: the connective, its value,
    /// and that operand.
    fn either(&self, site: crate::cst::NodeId, holds: bool) -> Option<(crate::cst::NodeId, bool, crate::cst::NodeId)> {
        let (mut site, mut holds) = (site, holds);
        loop {
            let up = self.ad.tree.node(site).enclosing_sites().next()?.id();
            match self.connective(up)?.fixing(holds) {
                Some(above) => (site, holds) = (up, above),
                None => return Some((up, holds, site)),
            }
        }
    }

    /// The test of the branch that decides `d`, and how it came out there.
    fn outcome(&self, d: Decided) -> Option<(Span, bool)> {
        use crate::model::file_analysis::{ArmRole, ControlKind};
        let c = self.constructs.get(&d.of).filter(|c| c.kind == ControlKind::Branch)?;
        let went = |r: ArmRole| if let ArmRole::When(holds) = r { Some(holds) } else { None };
        let holds = match d.arm {
            Some(region) => c.arms.iter().find(|a| a.span.start >= region.start && a.span.end <= region.end).and_then(|a| went(a.role))?,
            // No arm runs there, so it is the way none is for.
            None => !c.arms.iter().find_map(|a| went(a.role))?,
        };
        Some((c.cond?, holds))
    }

    /// `above`, with what the node at `site` decides by itself, as the test
    /// of a construct, laid in front.
    fn with_own(&self, site: crate::cst::NodeId, holds: bool, above: Known) -> Known {
        use crate::model::file_analysis::ArmRole;
        let ad = self.ad;
        let Known { mut rest, past } = above;
        let mut own = Vec::new();
        for cond in ad.tags.on(site).map(|ix| &ad.events()[ix]).filter(|t| t.cap == Capture::Ctl(CtlCap::Cond)) {
            let Some(e) = Chains::branch(ad, cond.match_id).or_else(|| ad.in_match(cond.match_id, Capture::Ctl(CtlCap::Loop))) else {
                continue;
            };
            let (of, tested) = (self.chains.span(e), cond.span().end);
            let arms = self.chains.positions(ad, cond.match_id).into_iter().filter(|(_, h)| *h == holds);
            let arms = arms.map(|(arm, _)| Decided { of, tested, arm: Some(arm) });
            if matches!(self.connective(e.site), Some(Connective::And | Connective::Or)) {
                for next in arms {
                    let end = rest.and_then(|r| r.arm).or(next.arm).map(|arm| arm.end);
                    rest = Some(Decided { arm: next.arm.zip(end).map(|(arm, end)| Span { start: arm.start, end }), ..next });
                }
            } else {
                own.extend(arms);
            }
            // A construct with no arm where its condition goes one way runs
            // none there: that path carries what the test proves. A loop's
            // body runs where its test holds.
            let runs = |r: ArmRole| r == ArmRole::When(holds) || (holds && r == ArmRole::Body);
            if !self.constructs.get(&of).is_some_and(|c| c.arms.iter().any(|a| runs(a.role))) {
                own.push(Decided { of, tested, arm: None });
            }
        }
        let past = match own.is_empty() {
            true => past,
            false => own.into_iter().chain(past.iter().copied()).collect(),
        };
        Known { rest, past }
    }
}

/// Puts each arm of a choice (`p ? A : B`) under what the tests before it
/// leave the values they read.
fn test_choices(out: &mut crate::build::query_extract::SkeletonAnalysis) {
    use crate::model::witnesses::WitnessSource;
    let tested = crate::model::file_analysis::TestedChains::of(&out.control);
    for w in &mut out.witnesses {
        let (WitnessAttachment::BranchArm(_), WitnessPayload::Edge(WitnessAttachment::Expr(value))) = (&w.attachment, &w.payload) else { continue };
        let tests = tested.on(*value);
        if w.source == WitnessSource::Builder("branch_arm".into()) && !tests.is_empty() {
            w.payload = std::mem::replace(&mut w.payload, StatedType::unknown().into()).under(tests);
        }
    }
    for (cond, holds, tests) in tested.outcomes {
        let any = StatedType::tuple_of(Vec::new(), crate::model::file_analysis::ListForm::Values);
        out.witnesses.push(super::flow::skeleton_witness(WitnessAttachment::Outcome { cond, holds }, "outcome", WitnessPayload::from(any).under(tests), cond));
    }
}

/// A test's subject: the token, and what of it a proof lands on.
#[derive(Clone)]
struct Tested {
    /// The subject as written, and where: two spelled alike are one.
    of: (ScopeId, String),
    token: Span,
    expr: ExprId,
    /// The name the subject reads, unless it is surely a member.
    variable: Option<String>,
    /// The read the test makes of it.
    value: Span,
}

/// A type one operand of a choice (`$x instanceof A || $x instanceof B`)
/// proves of its subject where it decides the choice.
struct Either {
    operand: crate::cst::NodeId,
    ty: StatedType,
    subject: Tested,
    test: Span,
    /// What the subject's value must be for the operand to hold.
    needs: Option<KindTest>,
}

/// A test that states its subject's type over the rest of a chain.
struct TypedRest {
    subject: Tested,
    test: Span,
    ty: StatedType,
    over: Span,
    /// Where the test's operand ends.
    tested: Point,
}

/// Per branch, the end of the node its statement runs in: past the
/// branch, a test's join holds no further, since past that end control
/// may come from where the test never ran.
fn control_bounds(ad: &Adorned<'_, '_>, chains: &Chains) -> HashMap<Span, Point> {
    // A branch that is a statement's whole chain (`@ctl.stmt`, `G || throw
    // …`) runs among that statement's neighbours.
    let tagged = |site: crate::cst::NodeId, cap| ad.tags.on(site).any(|ix| ad.events()[ix].cap == cap);
    ad.events()
        .iter()
        .filter(|e| matches!(e.cap, Capture::Ctl(CtlCap::Branch | CtlCap::BranchLater | CtlCap::Loop)))
        .filter_map(|e| {
            let mut up = ad.tree.node(e.site).enclosing_sites();
            let mut around = up.next()?;
            if tagged(around.id(), Capture::Ctl(CtlCap::Stmt)) {
                around = up.next()?;
            }
            Some((chains.span(e), around.ts().end_position()))
        })
        .collect()
}

/// The value a subject token names: the variable read it is the name token
/// of (php's `$w` around `w`), else the token's own node.
fn subject_value(ad: &Adorned<'_, '_>, v: &Event) -> Span {
    ad.on(v)
        .filter(|t| t.cap == Capture::Expr(ExprCap::ReadVarName))
        .find_map(|t| ad.in_match(t.match_id, Capture::Expr(ExprCap::ReadVar)))
        .map_or(v.span(), Event::span)
}

/// The document's `@ctl` matches as one view, each match its captures. A
/// leave counts only as a statement of an arm (or as the arm itself): one
/// nested in a construct the document does not describe says nothing about
/// whether the arm comes out.
fn control_view(ad: &Adorned<'_, '_>, chains: &Chains) -> crate::model::file_analysis::ControlView {
    let arm_sites: std::collections::HashSet<crate::cst::NodeId> = ad
        .events()
        .iter()
        .filter(|e| matches!(e.cap, Capture::Ctl(c) if c.is_arm() || c == CtlCap::Body))
        .map(|e| e.site)
        .collect();
    // A bare block's statements run where it stands, so one is in sequence
    // where the block is.
    let blocks: std::collections::HashSet<crate::cst::NodeId> =
        ad.events().iter().filter(|e| e.cap == Capture::Flow(FlowCap::Block)).map(|e| e.site).collect();
    let in_sequence = |site: crate::cst::NodeId| {
        let mut site = site;
        loop {
            if arm_sites.contains(&site) {
                return true;
            }
            let Some(up) = ad.tree.node(site).enclosing_sites().next() else { return false };
            let node = ad.tree.node(site);
            if !node.is_statement() || node.parent_raw() != Some(up) {
                return false;
            }
            if arm_sites.contains(&up.id()) {
                return true;
            }
            if !blocks.contains(&up.id()) {
                return false;
            }
            site = up.id();
        }
    };
    // A value in parentheses is the value: a test or an arm spelled `(A && B)`
    // is the branch in it.
    let ungrouped = |site: crate::cst::NodeId| {
        let mut node = ad.tree.node(site);
        while ad.tags.on(node.id()).any(|ix| ad.events()[ix].cap == Capture::Narrow(NarrowCap::Group)) {
            let Some(inner) = first_statement(node) else { break };
            node = inner;
        }
        node
    };
    let branch = |site: crate::cst::NodeId| {
        let node = ad.tree.node(site).ts();
        let end = chains.ends.get(&site).copied().unwrap_or(node.end_position());
        (CtlCap::Branch, site.index(), Span { start: node.start_position(), end }, "", end)
    };
    let mut returns = Vec::new();
    let mut unread = Vec::new();
    let mut by_match: std::collections::BTreeMap<usize, Vec<(CtlCap, usize, Span, &str, tree_sitter::Point)>> = Default::default();
    for e in ad.events() {
        if let Capture::Ctl(c) = e.cap {
            if c == CtlCap::LeaveReturn {
                returns.push(e.span());
            }
            if c == CtlCap::Body && ad.tree.node(e.site).ts().has_error() {
                unread.push(e.span());
            }
            // A gate is a call its statement runs: the statement the `gate`
            // walk reached is what runs in sequence.
            let placed = match c {
                CtlCap::Gate => match e.payload.as_deref() {
                    Some(Payload::Runs(statement)) => in_sequence(*statement),
                    _ => in_sequence(e.site),
                },
                c if c.is_leave() => in_sequence(e.site),
                _ => true,
            };
            if !placed {
                continue;
            }
            if c == CtlCap::BranchLater {
                if let Some(&site) = chains.stated_by.get(&e.site) {
                    by_match.entry(e.match_id).or_default().push(branch(site));
                }
                continue;
            }
            let node = ungrouped(e.site);
            let span = match node.id() == e.site || !(c.is_arm() || c == CtlCap::Cond) {
                true => e.span(),
                false => crate::cst::node_to_span(node.ts()),
            };
            let tail = match c {
                c if c.is_arm() => last_statement(node).map_or(span.end, |s| s.ts().end_position()),
                _ => span.end,
            };
            by_match.entry(e.match_id).or_default().push((c, e.site.index(), span, &e.text, tail));
        }
    }
    let mut view = crate::build::builder::control::control_view(by_match.into_values().chain(chains.failing.iter().filter_map(|(&before, rest)| match *rest {
        Rest::Branch(next, span) => Some(vec![branch(before), (CtlCap::Else, next.index(), span, "", span.end)]),
        Rest::Body(_) => None,
    })));
    for b in &mut view.bodies {
        b.readable = !unread.contains(&b.span);
    }
    view.returns = returns;
    view
}

/// The first of the statements `node` runs in sequence
/// ([`crate::cst::SyntaxNode::is_statement`]).
fn first_statement<'a, 't>(node: crate::cst::SyntaxNode<'a, 't>) -> Option<crate::cst::SyntaxNode<'a, 't>> {
    std::iter::successors(node.first_child(), |c| c.next()).find(|c| c.is_statement())
}

/// The last of them, looked for from the end.
fn last_statement<'a, 't>(node: crate::cst::SyntaxNode<'a, 't>) -> Option<crate::cst::SyntaxNode<'a, 't>> {
    std::iter::successors(node.last_child(), |c| c.prev()).find(|c| c.is_statement())
}

pub(super) fn finish(st: &mut ExtractState) {
    let chains = Chains::of(st.adorned);
    let control = control_view(st.adorned, &chains);
    // The use-after-move check reads the constructs' spans to decide
    // whether a move is straight-line in its scope.
    st.out.control_regions = control.constructs.iter().map(|c| c.span).collect();
    let n = &mut st.narrowing;
    let out = &mut st.out;
    // An `is` atom's `@narrow.type` names a class, which the language's
    // reading of a type spelling may know better (python's `str` is a
    // string), or one named by where the guard is written (php's `self`),
    // already an identity; with none, the subject is what its declared type
    // holds once the test proves it engaged (the pack's `narrow_guard`: an
    // optional's inner type). An atom is known where the conditions above
    // it put it.
    let ad = st.adorned;
    out.control_bounds = control_bounds(ad, &chains);
    let mut subjects = std::mem::take(&mut n.narrow_subjects);
    subjects.sort_by_key(|s| s.mid);
    let mut conditions = Conditions::of(ad, &chains, &control);
    let mut pending = Vec::new();
    let mut guards = Vec::new();
    let mut narrowings = Vec::new();
    let mut typed: Vec<TypedRest> = Vec::new();
    // What each test proves of its subject where it has one value.
    let mut decided: Vec<(Tested, Proof, Option<KindTest>, crate::cst::NodeId, Span, bool)> = Vec::new();
    let mut choices: std::collections::BTreeMap<(crate::cst::NodeId, bool), Vec<Either>> = Default::default();
    for Subject { mid, name: subject, scope, annot, tested } in subjects {
        let Some((kind, at_atom)) = [NarrowCap::Is, NarrowCap::Kind, NarrowCap::Set, NarrowCap::Unset, NarrowCap::Truthy]
            .into_iter()
            .find_map(|k| ad.in_match(mid, Capture::Narrow(k)).map(|e| (k, e)))
        else {
            continue;
        };
        let atom = match kind {
            NarrowCap::Is => match tested {
                Some(written) => written.value(out, st.pack, at_atom.start),
                None => annot.as_deref().and_then(st.pack.narrow_guard),
            }
            .map(|ty| {
                let passes = match at_atom.payload.as_deref() {
                    Some(Payload::Kinds(test)) => test.passes,
                    _ => Kinds::all(),
                };
                Atom::Is(ty, passes)
            }),
            NarrowCap::Kind => match at_atom.payload.as_deref() {
                Some(Payload::Kinds(test)) => Some(Atom::Kind(*test)),
                _ => None,
            },
            NarrowCap::Unset => Some(Atom::Unset),
            NarrowCap::Truthy => Some(Atom::Truthy),
            _ => Some(Atom::Set),
        };
        let Some(atom) = atom else { continue };
        // A member subject (`isinstance(self.x, T)`) narrows its place, which
        // only the assembled analysis can root (`PackPlaces`). So may a bare
        // name: only assembly knows whether it is a local or a member of an
        // elided receiver, and it keeps the place only for the member.
        let node = ad.in_match(mid, Capture::Narrow(NarrowCap::Var));
        let member = node.is_some_and(|v| ad.on_ixs(v).any(|i| st.minted[i].projects.is_some()));
        let Some(v) = node else { continue };
        let subject_expr = expr_on(ad, &mut st.minted, out, v);
        let value = ad.in_match(mid, Capture::Narrow(NarrowCap::Value)).map_or_else(|| subject_value(ad, v), Event::span);
        let token = v.span();
        let tested = Tested { of: (scope, v.text.to_string()), token, expr: subject_expr, variable: (!member).then(|| subject.clone()), value };
        for holds in [true, false] {
            let Some(proves) = atom.proves(holds) else { continue };
            let needs = atom.needs(holds);
            if let (Proof::Is(ty), Some((choice, value, operand))) = (&proves, conditions.either(at_atom.site, holds)) {
                let side = Either { operand, ty: ty.clone(), subject: tested.clone(), test: at_atom.span(), needs };
                choices.entry((choice, value)).or_default().push(side);
            }
            decided.push((tested.clone(), proves, needs, at_atom.site, at_atom.span(), holds));
        }
    }
    // Where each operand of a choice proves a type of one subject, the choice
    // proves that it is one of them, as a test of its own. A choice is deeper
    // than one around it, so the later node is read first.
    while let Some(((choice, value), sides)) = choices.pop_last() {
        let mut by_subject: std::collections::BTreeMap<(ScopeId, String), Vec<Either>> = Default::default();
        sides.into_iter().for_each(|side| by_subject.entry(side.subject.of.clone()).or_default().push(side));
        for sides in by_subject.into_values() {
            if sides.iter().all(|s| s.operand == sides[0].operand) {
                continue;
            }
            let Some(ty) = StatedType::any_of(sides.iter().map(|s| Some(s.ty.clone())), &st.pack.lattice) else { continue };
            let needs = sides.iter().map(|s| s.needs).reduce(|a, b| a?.or(b?)).flatten();
            // What is written past the first of the tests ends what it says.
            let Either { subject, test, .. } = sides.into_iter().min_by_key(|s| s.test.start).expect("two sides");
            if let Some((above, value, operand)) = conditions.either(choice, value) {
                let side = Either { operand, ty: ty.clone(), subject: subject.clone(), test, needs };
                choices.entry((above, value)).or_default().push(side);
            }
            decided.push((subject, Proof::Is(ty), needs, choice, test, value));
        }
    }
    use crate::model::witnesses::Unstripped;
    let mut outcomes: Vec<(Span, bool, Vec<ValueTest>)> = Vec::new();
    for (tested_of, proves, needs, site, test, holds) in decided {
        let class = match &proves {
            Proof::Is(ty) if *ty != StatedType::null() => Some(ty.clone()),
            _ => None,
        };
        // What the test proves of its subject.
        let proof = |unstripped: Unstripped| {
            use crate::model::witnesses::ProjectionStep;
            match &proves {
                Proof::Is(t) => WitnessPayload::from(t.clone()),
                // The subject as the test reads it: the condition and the
                // regions it decides are disjoint, so the projection never
                // reads its own narrowing.
                Proof::Defined => WitnessPayload::Projected {
                    base: WitnessAttachment::Expr(tested_of.value),
                    step: ProjectionStep::Defined(unstripped),
                },
                Proof::Tested(test) => WitnessPayload::Projected {
                    base: WitnessAttachment::Expr(tested_of.value),
                    step: ProjectionStep::Admits(crate::model::witnesses::Use::Kind(*test)),
                },
            }
        };
        let (scope, subject_expr) = (tested_of.of.0, tested_of.expr);
        let record = |of: Span, since: Span, fact: GuardFact| GuardRecord {
            subject: tested_of.token,
            subject_expr,
            variable: tested_of.variable.clone(),
            scope,
            of,
            since,
            fact,
        };
        let Known { rest, past } = conditions.known(site, holds);
        if let (Some(ty), Some(Decided { tested, arm: Some(over), .. })) = (class, rest) {
            typed.push(TypedRest { subject: tested_of.clone(), test, ty, over, tested });
        }
        // Only what the whole condition decides, or a way past a
        // connective, can hold past its construct: a test before the
        // last of a chain says nothing on the ways that leave after it.
        for (d @ Decided { of, tested, arm }, joins) in rest.into_iter().map(|d| (d, false)).chain(past.iter().map(|&d| (d, true))) {
            if let Some((needs, (cond, went))) = needs.zip(conditions.outcome(d)) {
                outcomes.push((cond, went, vec![(WitnessAttachment::Expr(tested_of.value), Holds::Kind(needs))]));
            }
            let since = Span { start: test.end, end: tested };
            let fact = match arm {
                Some(region) => {
                    let refined = proof(Unstripped::Silent);
                    narrowings.push(crate::build::query_extract::PlaceNarrowing {
                        subject: subject_expr,
                        refined: refined.clone(),
                        region,
                        since,
                    });
                    if let Some(subject) = &tested_of.variable {
                        pending.push((subject.clone(), refined, region, since, scope));
                    }
                    GuardFact::Narrowed(region)
                }
                None => GuardFact::Untaken(proof(Unstripped::Itself)),
            };
            guards.push(record(of, since, fact));
            if joins {
                guards.push(record(of, Span { start: of.end, end: of.end }, GuardFact::Seed));
            }
        }
    }
    // Two tests that each state a type (`$x instanceof A && $x instanceof B`)
    // both stand: past the later one, the subject is also what it held there.
    typed.sort_by(|a, b| a.subject.of.cmp(&b.subject.of).then(a.test.start.cmp(&b.test.start)));
    // The tests around the one at hand, each with whether what stands past it
    // is its own type alone.
    let mut around: Vec<(&TypedRest, bool)> = Vec::new();
    for t in &typed {
        while around.last().is_some_and(|(a, _)| a.subject.of != t.subject.of || t.test.end > a.over.end || t.test.start < a.over.start) {
            around.pop();
        }
        let alone = around.last().is_none_or(|(a, alone)| *alone && a.ty == t.ty);
        if let Some((before, _)) = around.last().filter(|_| !alone) {
            let refined = crate::model::witnesses::WitnessPayload::Edge(crate::model::witnesses::WitnessAttachment::Expr(t.subject.value));
            let since = Span { start: before.test.end, end: t.tested };
            narrowings.push(crate::build::query_extract::PlaceNarrowing { subject: t.subject.expr, refined: refined.clone(), region: t.over, since });
            if let Some(name) = &t.subject.variable {
                pending.push((name.clone(), refined, t.over, since, t.subject.of.0));
            }
        }
        around.push((t, alone));
    }
    out.control = control;
    out.control.tested = crate::model::file_analysis::TestedPaths::of(&out.control.constructs, outcomes);
    test_choices(out);
    out.guards.extend(guards);
    out.place_narrowings.extend(narrowings);
    // Each region ends at the first rebind of its subject's binding, which
    // only the assembled analysis knows (`bind_variable_regions`). Every one
    // is a guard's proof, and says so beside it, cut with it.
    for (name, refined, region, since, scope) in pending {
        let attachment = crate::model::witnesses::WitnessAttachment::Variable { name, scope };
        let proof = refined.proof();
        for payload in [refined, proof] {
            let fact = crate::model::witnesses::Witness {
                attachment: attachment.clone(),
                source: crate::model::witnesses::WitnessSource::Builder("skeleton-narrow".into()),
                payload,
                span: region,
            };
            out.variable_regions.push(crate::model::file_analysis::VariableRegion { fact, since: Some(since) });
        }
    }
    // A use holds where the variable read holds, so it is cut with it.
    for (name, scope, obs, region) in std::mem::take(&mut st.flow.observations) {
        let fact = crate::model::witnesses::Witness {
            attachment: crate::model::witnesses::WitnessAttachment::Uses(Box::new(crate::model::witnesses::WitnessAttachment::Variable { name, scope })),
            source: crate::model::witnesses::WitnessSource::Builder("skeleton-use".into()),
            payload: crate::model::witnesses::WitnessPayload::Used {
                needs: crate::model::witnesses::Use::Scalar(obs),
                operand: crate::model::file_analysis::Span { start: region.start, end: region.start },
            },
            span: region,
        };
        out.variable_regions.push(crate::model::file_analysis::VariableRegion { fact, since: None });
    }
    // std::move sites → moved-from facts. The qualifier/name verify the
    // call IS `std::move` here (no query predicates), so the diagnostic never
    // sees the call shape — it reads the recorded subject + span + scope. The
    // subject becomes a place once the assembled analysis can root it.
    let ad = st.adorned;
    let text = |mid, cap| ad.in_match(mid, Capture::Move(cap)).map(|t| &*t.text);
    for &(mid, span, scope) in &n.move_calls {
        if text(mid, MoveCap::Scope) == Some("std") && text(mid, MoveCap::Name) == Some("move") {
            if let Some(v) = ad.in_match(mid, Capture::Move(MoveCap::Var)) {
                let subject = expr_on(ad, &mut st.minted, out, v);
                out.moved_from.push(crate::build::query_extract::MoveCall {
                    spelling: v.text.to_string(),
                    subject,
                    call: span,
                    scope,
                });
            }
        }
    }
}
