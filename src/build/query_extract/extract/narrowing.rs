//! `@narrow.*`, `@move.*` and the region captures: guard narrowing over
//! the arms a condition decides, and `std::move` sites for the use-after-move
//! check.

use super::*;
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
    /// A `@type.<relative>` mark on the guard's type and the class the
    /// guard is written in, which the mark names a class through; outside
    /// every class it names none.
    relative: Option<(RelativeClass, Option<String>)>,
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
            let relative = st
                .adorned
                .in_match(e.match_id, Capture::Narrow(NarrowCap::Type))
                .and_then(|t| super::defs::names_relative(st.adorned, t))
                .map(|rel| (rel, super::scopes::enclosing_class(st).map(str::to_string)));
            let n = &mut st.narrowing;
            // Innermost declaration first, so a same-named var in a sibling
            // function never supplies the declared type.
            let annot = st
                .scope_stack
                .iter()
                .rev()
                .find_map(|&(_, sid)| n.annot_text_by_var.get(&(subject.clone(), sid)).cloned());
            n.narrow_subjects.push(Subject { mid: e.match_id, name: subject, scope: st.cur_scope, annot, relative });
        }
        Capture::Move(MoveCap::Call) => {
            // Drop moves inside an unevaluated operand
            // (`noexcept(...)`/`sizeof(...)`/`decltype(...)`) — they never
            // execute, so nothing is moved-from (rule #10: the property is
            // "does this move run", asked of the region, not a shape-branch
            // downstream).
            let ad = st.adorned;
            if !st.around(e).any(|a| ad.events()[a].cap == Capture::Unevaluated) {
                st.narrowing.move_calls.push((e.match_id, e.span(), st.cur_scope));
            }
        }
        _ => {}
    }
}

/// What an atom proves of its subject.
enum Atom {
    /// The subject is this type where the atom holds.
    Is(StatedType),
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
}

impl Atom {
    /// What the subject is where the atom evaluates to `holds`. "Not a
    /// Foo" names no type, so a failed `is` proves nothing.
    fn proves(&self, holds: bool) -> Option<Proof> {
        match (self, holds) {
            (Atom::Is(t), true) => Some(Proof::Is(t.clone())),
            (Atom::Set, false) | (Atom::Unset, true) => Some(Proof::Is(StatedType::null())),
            (Atom::Set, true) | (Atom::Unset, false) | (Atom::Truthy, true) => Some(Proof::Defined),
            (Atom::Is(_) | Atom::Truthy, false) => None,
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

/// The value an operand under `path` (nearest the operand first) has
/// where the condition at its top is `holds`, if the condition fixes it:
/// `A && B` holding fixes both sides, `A || B` failing fixes both, and the
/// other two outcomes fix neither side alone.
fn through(path: &[Connective], mut holds: bool) -> Option<bool> {
    for c in path.iter().rev() {
        match c {
            Connective::Not => holds = !holds,
            Connective::And if !holds => return None,
            Connective::Or if holds => return None,
            Connective::And | Connective::Or | Connective::Group => {}
        }
    }
    Some(holds)
}

/// The regions match `mid`'s positions cover, each with whether its
/// condition holds there.
fn positions(ad: &Adorned<'_, '_>, mid: usize) -> Vec<(Span, bool)> {
    ad.of_match(mid)
        .filter_map(|e| match e.cap {
            Capture::Ctl(CtlCap::Then) => Some((e.span(), true)),
            Capture::Ctl(CtlCap::Else) => Some((e.span(), false)),
            _ => None,
        })
        .collect()
}

/// One condition above an atom that the climb reaches through
/// connectives alone: its match, the construct it decides, and the path
/// from the atom up to it. An atom under any other node (an argument of a
/// call) is no part of the condition around that node.
struct Decision {
    mid: usize,
    of: Span,
    path: Vec<Connective>,
}

fn decisions(ad: &Adorned<'_, '_>, atom: &Event) -> Vec<Decision> {
    let mut out = Vec::new();
    let mut path = Vec::new();
    let node = ad.tree.node(atom.site);
    for site in std::iter::once(node).chain(node.enclosing_sites()) {
        let tags = || ad.tags.on(site.id()).map(|ix| &ad.events()[ix]);
        if site != node {
            let Some(c) = tags().find_map(connective) else { break };
            path.push(c);
        }
        for cond in tags().filter(|t| t.cap == Capture::Ctl(CtlCap::Cond)) {
            // A loop that tests before its first pass is left where a test
            // fails; one that runs once first is left past a pass, which
            // its test decides nothing about on entry.
            let Some(of) = [CtlCap::Branch, CtlCap::Loop]
                .into_iter()
                .find_map(|k| ad.in_match(cond.match_id, Capture::Ctl(k)))
                .map(Event::span)
            else {
                continue;
            };
            out.push(Decision { mid: cond.match_id, of, path: path.clone() });
        }
    }
    out
}

/// Per branch, the end of the node its statement runs in: past the
/// branch, a test's join holds no further, since past that end control
/// may come from where the test never ran.
fn control_bounds(ad: &Adorned<'_, '_>) -> HashMap<Span, Point> {
    // A branch that is a statement's whole chain (`@ctl.stmt`, `G || throw
    // …`) runs among that statement's neighbours.
    let tagged = |site: crate::cst::NodeId, cap| ad.tags.on(site).any(|ix| ad.events()[ix].cap == cap);
    ad.events()
        .iter()
        .filter(|e| matches!(e.cap, Capture::Ctl(CtlCap::Branch | CtlCap::Loop)))
        .filter_map(|e| {
            let mut up = ad.tree.node(e.site).enclosing_sites();
            let mut around = up.next()?;
            if tagged(around.id(), Capture::Ctl(CtlCap::Stmt)) {
                around = up.next()?;
            }
            Some((e.span(), around.ts().end_position()))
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
fn control_view(ad: &Adorned<'_, '_>) -> crate::model::file_analysis::ControlView {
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
    // A block's statements are listed once, however many of its calls ask.
    let mut sequences: HashMap<crate::cst::NodeId, std::collections::HashSet<crate::cst::NodeId>> = HashMap::new();
    let mut in_sequence = |site: crate::cst::NodeId| {
        let mut site = site;
        loop {
            if arm_sites.contains(&site) {
                return true;
            }
            let Some(up) = ad.tree.node(site).enclosing_sites().next() else { return false };
            let runs = sequences.entry(up.id()).or_insert_with(|| statements(ad.tree, up).map(|s| s.id()).collect());
            if !runs.contains(&site) {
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
            let Some(inner) = statements(ad.tree, node).next() else { break };
            node = inner;
        }
        node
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
            let node = ungrouped(e.site);
            let span = match node.id() == e.site || !(c.is_arm() || c == CtlCap::Cond) {
                true => e.span(),
                false => crate::cst::node_to_span(node.ts()),
            };
            let tail = match c {
                c if c.is_arm() => statements(ad.tree, node).last().map_or(span.end, |s| s.ts().end_position()),
                _ => span.end,
            };
            by_match.entry(e.match_id).or_default().push((c, e.site.index(), span, &e.text, tail));
        }
    }
    let mut view = crate::build::builder::control::control_view(by_match.into_values());
    for b in &mut view.bodies {
        b.readable = !unread.contains(&b.span);
    }
    view.returns = returns;
    view
}

/// The statements `node` runs in sequence: its named children outside
/// every field. A child in a field is a part (a loop's body, a condition),
/// and a comment is no statement.
fn statements<'a, 't>(
    tree: &'a crate::cst::Structure<'t>,
    node: crate::cst::SyntaxNode<'a, 't>,
) -> impl Iterator<Item = crate::cst::SyntaxNode<'a, 't>> {
    let mut cursor = node.ts().walk();
    let mut out = Vec::new();
    if cursor.goto_first_child() {
        loop {
            let child = cursor.node();
            if child.is_named() && !child.is_extra() && cursor.field_id().is_none() {
                out.extend(tree.lift(child));
            }
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }
    #[cfg(test)]
    STATEMENTS_LISTED.with(|n| n.set(n.get() + out.len()));
    out.into_iter()
}

#[cfg(test)]
thread_local! {
    static STATEMENTS_LISTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many statements this thread's extractions have listed: the work of
/// placing calls in sequence, for the test that pins it. Read as a
/// difference.
#[cfg(test)]
pub(in crate::build::query_extract) fn statements_listed() -> usize {
    STATEMENTS_LISTED.with(|n| n.get())
}

pub(super) fn finish(st: &mut ExtractState) {
    st.out.control = control_view(st.adorned);
    // The use-after-move check reads the constructs' spans to decide
    // whether a move is straight-line in its scope.
    st.out.control_regions = st.out.control.constructs.iter().map(|c| c.span).collect();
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
    out.control_bounds = control_bounds(ad);
    let mut subjects = std::mem::take(&mut n.narrow_subjects);
    subjects.sort_by_key(|s| s.mid);
    let mut pending = Vec::new();
    let mut guards = Vec::new();
    let mut narrowings = Vec::new();
    for Subject { mid, name: subject, scope, annot, relative } in subjects {
        let Some((kind, at_atom)) = [NarrowCap::Is, NarrowCap::Set, NarrowCap::Unset, NarrowCap::Truthy]
            .into_iter()
            .find_map(|k| ad.in_match(mid, Capture::Narrow(k)).map(|e| (k, e)))
        else {
            continue;
        };
        let atom = match kind {
            NarrowCap::Is => match (ad.in_match(mid, Capture::Narrow(NarrowCap::Type)), &relative) {
                (Some(_), Some((rel, class))) => {
                    class.as_ref().and_then(|c| out.relative_class(*rel, c)).map(StatedType::class)
                }
                (Some(t), None) => {
                    Some((st.pack.annot_type)(&t.text).unwrap_or_else(|| StatedType::class(t.text.as_ref() as &str)))
                }
                (None, _) => annot.as_deref().and_then(st.pack.narrow_guard),
            }
            .map(Atom::Is),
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
        // What the atom proves of its subject where the condition is `holds`,
        // read where the test leaves control (`at`).
        use crate::model::witnesses::Unstripped;
        let proof = |holds: bool, at: Point, path: &[Connective], unstripped: Unstripped| {
            use crate::model::witnesses::{ProjectionStep, WitnessAttachment, WitnessPayload};
            Some(match atom.proves(through(path, holds)?)? {
                Proof::Is(t) => WitnessPayload::from(match relative {
                    Some(_) => t,
                    None => written_type_at(out, &st.pack.names, t, at),
                }),
                // The subject as the test reads it: the condition and the
                // regions it decides are disjoint, so the projection never
                // reads its own narrowing.
                Proof::Defined => WitnessPayload::Projected {
                    base: WitnessAttachment::Expr(value),
                    step: ProjectionStep::Defined(unstripped),
                },
            })
        };
        let record = |of: Span, since: Span, fact: GuardFact| GuardRecord {
            subject: v.span(),
            subject_expr,
            variable: (!member).then(|| subject.clone()),
            scope,
            of,
            since,
            fact,
        };
        for Decision { mid: cond, of, path } in decisions(ad, at_atom) {
            let mut decided = false;
            let tested = ad.in_match(cond, Capture::Ctl(CtlCap::Cond)).map_or(of.end, |c| c.span().end);
            let since = Span { start: at_atom.span().end, end: tested };
            for (region, holds) in positions(ad, cond) {
                let Some(refined) = proof(holds, region.start, &path, Unstripped::Silent) else { continue };
                decided = true;
                guards.push(record(of, since, GuardFact::Narrowed(region)));
                narrowings.push(crate::build::query_extract::PlaceNarrowing {
                    subject: subject_expr,
                    refined: refined.clone(),
                    region,
                    since,
                });
                if !member {
                    pending.push((subject.clone(), refined, region, since, scope));
                }
            }
            // A construct with no arm where its condition goes one way runs
            // none there: that path carries what the test proves.
            // A loop's body runs where its test holds.
            use crate::model::file_analysis::{ArmRole, ControlKind};
            let construct = out
                .control
                .constructs
                .iter()
                .find(|c| c.span == of && matches!(c.kind, ControlKind::Branch | ControlKind::Loop { once: false, .. }));
            for holds in [true, false] {
                let runs = |r: ArmRole| r == ArmRole::When(holds) || (holds && r == ArmRole::Body);
                if construct.is_some_and(|c| c.arms.iter().any(|a| runs(a.role))) {
                    continue;
                }
                if let Some(payload) = proof(holds, tested, &path, Unstripped::Itself) {
                    decided = true;
                    guards.push(record(of, since, GuardFact::Untaken(payload)));
                }
            }
            if decided {
                guards.push(record(of, Span { start: of.end, end: of.end }, GuardFact::Seed));
            }
        }
    }
    out.guards.extend(guards);
    out.place_narrowings.extend(narrowings);
    // Each region ends at the first rebind of its subject's binding, which
    // only the assembled analysis knows (`bind_variable_regions`). Every one
    // is a guard's proof, and says so beside it, cut with it.
    for (name, refined, region, since, scope) in pending {
        let attachment = crate::model::witnesses::WitnessAttachment::Variable { name, scope };
        for payload in [refined, crate::model::witnesses::WitnessPayload::Proof] {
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
    let text = |mid, cap| ad.in_match(mid, Capture::Move(cap)).map(|t| t.text.as_str());
    for &(mid, span, scope) in &n.move_calls {
        if text(mid, MoveCap::Scope) == Some("std") && text(mid, MoveCap::Name) == Some("move") {
            if let Some(v) = ad.in_match(mid, Capture::Move(MoveCap::Var)) {
                let subject = expr_on(ad, &mut st.minted, out, v);
                out.moved_from.push(crate::build::query_extract::MoveCall {
                    spelling: v.text.clone(),
                    subject,
                    call: span,
                    scope,
                });
            }
        }
    }
}
