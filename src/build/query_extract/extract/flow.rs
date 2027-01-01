//! `@flow.*`, `@expr.*`, `@obs.*`, `@domain.*`, `@shape.*`: values — where
//! they come from, what an expression evaluates to, and how a use observes
//! its operand. Lowered to type witnesses; the flow edges stay as the
//! provenance tier above them.

use super::*;
use crate::model::file_analysis::WriteKey;
use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
use std::collections::{BTreeMap, HashMap};

/// A `@flow.target` as the walk found it.
struct Target {
    name: String,
    /// The scopes it binds in.
    scopes: Vec<ScopeId>,
    /// Where the write lands (`written_at`).
    at: Point,
    /// Whether the write resets the binding where it lands.
    resets: bool,
    /// The target token, and its event.
    token: Span,
    ix: usize,
    /// The type its declaration states, where one is there to read.
    declared: Declared,
    /// Which values of it the documentation types, where it may.
    documented: Option<Collects>,
    /// The namespace the token's `@space.*` names: a data member's
    /// declaration is its member identity's, so two members of one name in
    /// one class (php's `const X` and `$X`) never share a fact.
    space: Option<crate::model::file_analysis::NamespaceId>,
    /// The token declares a free constant (`@mark.constant`): its value is
    /// the constant's own, never a variable's of its name.
    constant: bool,
    /// The value it stores, where a comment types it.
    claimed: Option<Span>,
}

#[derive(Default)]
pub(super) struct State {
    /// Each `@flow.target`'s binding, by its match: what only the walk at
    /// it knows.
    flow_targets: BTreeMap<usize, Target>,
    /// Rebind shapes with no inflowing value (loop vars: `for x in …`,
    /// `for (auto x : …)`) — they mint a `Rebind` FlowEdge so the narrowing
    /// cutoff sees them, exactly like Perl's `foreach` var. By name, scope,
    /// where the write lands, and the token's event.
    pub(super) flow_rebinds: Vec<(String, ScopeId, Point, usize)>,
    /// Usage-site evidence awaiting the rebind cutoff, which reads the
    /// finished flow edges (`narrowing::finish`): the observed name, its
    /// scope, the observation, and its region before the cutoff.
    pub(super) observations: Vec<(String, ScopeId, crate::model::witnesses::ScalarUse, Span)>,
    /// The values comments type, their types unread until every row is in.
    claimed: Vec<Claimed>,
    /// The writes comments make.
    claims: Vec<crate::model::file_analysis::FlowEdge>,
    /// The choices whose value already reads their arms.
    choices: std::collections::HashSet<crate::cst::NodeId>,
    /// The targets that take a value apart, as far as the walk has read each.
    unpacks: HashMap<crate::cst::NodeId, Unpacking>,
}

/// A `@flow.unpack` target the walk is in.
#[derive(Clone, Copy)]
struct Unpacking {
    /// Where every write in it lands, however deep, when one node is the
    /// whole write (`@flow.assign`).
    lands: Option<Point>,
    /// The position its next element takes.
    next: u32,
    /// An element before the next one takes a run of values, so how far
    /// along the next one's stands is not known.
    past_rest: bool,
    /// Its places are keys of the value (`@flow.unpack_keys`).
    by_key: bool,
}

/// Where a target event's write lands, and whether it lands there as a
/// reset. A `@flow.assign` match writes at its assignment's end, after every
/// read the assignment makes, and resets the variable there
/// (`docs/adr/flow-narrowing.md`), and so does every target the assignment
/// takes its value apart into; any other is bound at its own token.
fn written_at(ad: &Adorned, unpacks: &HashMap<crate::cst::NodeId, Unpacking>, e: &Event) -> (Point, bool) {
    let lands = match ad.in_match(e.match_id, Capture::Flow(FlowCap::Slots)) {
        Some(holder) => unpacks.get(&holder.site).and_then(|u| u.lands),
        None => ad.in_match(e.match_id, Capture::Flow(FlowCap::Assign)).map(|a| a.end),
    };
    lands.map_or((e.start, false), |at| (at, true))
}

/// Where the slot a target takes of a value taken apart is an expression of
/// its own: at the target's start, before anything of the target itself is
/// read. A write of the target reads it as it reads any right side.
pub(super) fn handed(target: &Event) -> Span {
    Span { start: target.start, end: target.start }
}

/// The value a write of `target` stores, where its match says: the source,
/// or its slot of the value the target around it takes apart.
fn stored_value(ad: &Adorned, target: &Event) -> Option<Span> {
    let slot = || ad.in_match(target.match_id, Capture::Flow(FlowCap::Slots)).map(|_| handed(target));
    source_value_span(ad, target.match_id).or_else(slot)
}

/// The part of `base` match `mid`'s `@drill.*` names: a literal key or index
/// by its text, a computed one by its value.
fn drilled(ad: &Adorned, mid: usize, base: &Event) -> Option<WitnessPayload> {
    use crate::model::witnesses::{Composite, ProjectionStep};
    let part = |cap: DrillCap| ad.in_match(mid, Capture::Drill(cap));
    let number = |e: &Event| e.text.trim().parse::<i32>().ok();
    let base = WitnessAttachment::Expr(base.span());
    let step = if let Some(k) = part(DrillCap::Key) {
        ProjectionStep::HashKey(k.text.to_string())
    } else if let Some(i) = part(DrillCap::Index) {
        ProjectionStep::ArrayIndex(number(i)?)
    } else if let Some(i) = part(DrillCap::Ordinal) {
        ProjectionStep::ArrayIndex(number(i).filter(|&n| n >= 1)? - 1)
    } else {
        let key = WitnessAttachment::Expr(part(DrillCap::Computed)?.span());
        let by = crate::solver::graph::LookupBy::Either;
        return Some(WitnessPayload::Composite(Box::new(Composite::Lookup { of: base, key, by })));
    };
    Some(WitnessPayload::Projected { base, step })
}

/// The slot target `e` takes of the value the target around it takes apart.
fn slot_of(ad: &Adorned, unpacks: &HashMap<crate::cst::NodeId, Unpacking>, e: &Event, holder: &Event) -> Option<WitnessPayload> {
    use crate::model::witnesses::{Composite, ProjectionStep};
    let taken = unpacks.get(&holder.site)?;
    let node = ad.tree.node(e.site);
    let element = std::iter::once(node).chain(node.enclosing_sites()).take_while(|n| n.id() != holder.site).last()?;
    let marks = || ad.tags.on(element.id()).map(|ix| &ad.events()[ix]);
    let mut keyed = marks().filter(|m| m.cap == Capture::Flow(FlowCap::Slot)).peekable();
    if keyed.peek().is_some() {
        return keyed.find_map(|m| drilled(ad, m.match_id, holder));
    }
    if let Some(rest) = marks().find(|m| m.cap == Capture::Flow(FlowCap::SlotRest)) {
        let form = crate::model::file_analysis::ListForm::Ref;
        let value = WitnessAttachment::Expr(rest.span());
        return Some(WitnessPayload::Composite(Box::new(Composite::Each { key: None, value, form })));
    }
    let step = match taken.past_rest {
        true => ProjectionStep::Element,
        false if taken.by_key => ProjectionStep::HashKey(taken.next.to_string()),
        false => ProjectionStep::ArrayIndex(i32::try_from(taken.next).ok()?),
    };
    Some(WitnessPayload::Projected { base: WitnessAttachment::Expr(holder.span()), step })
}

/// The value that flows into target `e`, where its match says: its slot of
/// the value the target around it takes apart, a piece of what a loop
/// iterates, or the whole source.
fn inflow(
    ad: &Adorned,
    unpacks: &HashMap<crate::cst::NodeId, Unpacking>,
    witnesses: &mut Vec<Witness>,
    e: &Event,
) -> Option<WitnessPayload> {
    use crate::model::witnesses::ProjectionStep;
    let part = |cap: FlowCap| ad.in_match(e.match_id, Capture::Flow(cap));
    let of = |c: &Event| WitnessAttachment::Expr(c.span());
    if let Some(holder) = part(FlowCap::Slots) {
        let (slot, at) = (slot_of(ad, unpacks, e, holder)?, handed(e));
        witnesses.push(skeleton_witness(WitnessAttachment::Expr(at), "inflow", slot, at));
        return Some(WitnessPayload::Edge(WitnessAttachment::Expr(at)));
    }
    let iterated = [
        (FlowCap::Element, ProjectionStep::Element),
        (FlowCap::Key, ProjectionStep::Key),
        (FlowCap::ElementOrKey, ProjectionStep::ElementOrKey),
    ];
    iterated
        .into_iter()
        .find_map(|(cap, step)| Some(WitnessPayload::Projected { base: of(part(cap)?), step }))
        .or_else(|| Some(WitnessPayload::Edge(of(part(FlowCap::Source)?))))
}

/// Whether the match of `target` states a value its write stores.
pub(super) fn writes_a_value(ad: &Adorned, target: &Event) -> bool {
    ad.on(target).any(|on| {
        [FlowCap::Source, FlowCap::Slots, FlowCap::Element, FlowCap::Key, FlowCap::ElementOrKey]
            .into_iter()
            .any(|cap| ad.in_match(on.match_id, Capture::Flow(cap)).is_some())
    })
}

/// The value a comment types: the comment's `says` over the value `of`,
/// itself the expression at `at`.
struct Claimed {
    says: Written,
    of: Span,
    at: Span,
}

/// Write the variable `name`, where `lands`, the value it holds at `token`,
/// read as the comment's `said` types it.
pub(super) fn claim(st: &mut ExtractState, name: String, said: &Claim, at: Span, token: Span, lands: Point) {
    let says = Written::of(said.ty.clone(), || super::scopes::enclosing_class(st).map(str::to_string));
    let variable = WitnessAttachment::Variable { name: name.clone(), scope: st.cur_scope };
    st.out.witnesses.push(skeleton_witness(WitnessAttachment::Expr(token), "skeleton", WitnessPayload::Edge(variable), token));
    reset(&mut st.out.witnesses, name.clone(), st.cur_scope, lands);
    st.flow.claimed.push(Claimed { says, of: token, at });
    st.flow.claims.push(crate::model::file_analysis::FlowEdge {
        target_name: name,
        target_scope: st.cur_scope,
        target_at: lands,
        target_token: Some(token),
        source: at,
        extraction: crate::model::file_analysis::Extraction::HeldOr,
        reassigns: true,
    });
}

/// The value written to `target`, `of`, as the comment over the statement
/// types it, where one does.
fn claimed_write(st: &mut ExtractState, target: &Event, of: Span) -> Option<Span> {
    let ad = st.adorned;
    let written = ad.on(target).find(|on| on.cap == Capture::DocWritten)?;
    let comment = ad.in_match(written.match_id, Capture::Doc)?;
    let doc = ad.on_ixs(comment).find_map(|i| st.minted[i].doc.clone())?;
    // A comment that names no variable types the one value the statement
    // stores or iterates.
    let one = [FlowCap::Key, FlowCap::Slots].into_iter().all(|cap| ad.in_match(target.match_id, Capture::Flow(cap)).is_none());
    let name = (st.pack.shape_name)(&target.text);
    let said = doc.vars.iter().find(|c| c.name.as_ref().map_or(one, |(n, _)| (st.pack.shape_name)(n) == name))?;
    let says = Written::of(said.ty.clone(), || super::scopes::enclosing_class(st).map(str::to_string));
    let at = target.span();
    st.flow.claimed.push(Claimed { says, of, at });
    Some(at)
}

/// The member `name`, declared at `token` of the class body `scope` by a
/// comment that says it holds a `says`.
pub(super) fn declare_member(st: &mut ExtractState, name: &str, scope: ScopeId, token: Span, says: Written) {
    use crate::model::witnesses::{BoundType, Enforcement, Evidence, Extent};
    #[cfg(any(test, feature = "php"))]
    if let Some(class) = st.generic.get(&scope) {
        let declared = Declared { says: Some(says.clone()), ..Declared::default() };
        let gives = declared.on_the_object(&st.out, st.pack, class, token.start);
        st.out.field_gives.extend(gives.map(|g| (name.to_string(), scope, g)));
    }
    let Some(ty) = BoundType::declared(says.value(&st.out, st.pack, token.start)) else { return };
    let w = Witness {
        attachment: WitnessAttachment::Variable { name: name.to_string(), scope },
        source: WitnessSource::Builder("declared_type".into()),
        payload: WitnessPayload::Bound { ty, evidence: Evidence::Declared(Enforcement::Advisory), extent: Extent::Slot },
        span: st.out.scopes[scope.0 as usize].span,
    };
    st.out.decl_facts.push((scope, token.start, name.to_string(), w));
}

fn reset(witnesses: &mut Vec<Witness>, name: String, scope: ScopeId, at: Point) {
    witnesses.push(Witness {
        attachment: WitnessAttachment::Variable { name, scope },
        source: WitnessSource::Builder(crate::model::witnesses::RESET_SOURCE.into()),
        payload: WitnessPayload::Reset,
        span: Span { start: at, end: at },
    });
}

pub(super) fn skeleton_witness(attachment: WitnessAttachment, source: &str, payload: WitnessPayload, span: Span) -> Witness {
    Witness { attachment, source: WitnessSource::Builder(source.into()), payload, span }
}

pub(super) fn handle(st: &mut ExtractState, ix: usize, e: &Event) {
    if e.cap == Capture::Expr(ExprCap::ReadVar) && st.minted[ix].declares && !st.minted[ix].names_variable {
        return;
    }
    let pack = st.pack;
    let ad = st.adorned;
    let cur_scope = st.cur_scope;
    let (target_scopes, enclosing) = match e.cap {
        Capture::Flow(FlowCap::Target) => {
            (super::defs::binding_scopes(st, e), super::scopes::enclosing_class(st).map(str::to_string))
        }
        _ => (Vec::new(), None),
    };
    let f = &mut st.flow;
    let out = &mut st.out;
    match e.cap {
        Capture::Expr(ExprCap::Lit(lit)) => {
            let span = e.span();
            out.witnesses.push(skeleton_witness(
                WitnessAttachment::Expr(span),
                "skeleton",
                lit.value_type(&e.text, st.pack.literal_text).into(),
                span,
            ));
        }
        Capture::Expr(ExprCap::ReadVar) => {
            // a variable READ is an edge: Expr(span) resolves to
            // whatever the Variable resolves to — same shape the
            // builder's emit_expr_witness uses.
            let span = e.span();
            // …and a candidate local-var reference, resolved to its
            // declaration in into_file_analysis (goto-def + hover). Where the
            // document names the read's name token, that token is the
            // reference and the name; the node stays the value.
            let token_ix = ad.in_match_ix(e.match_id, Capture::Expr(ExprCap::ReadVarName)).unwrap_or(ix);
            let token = &ad.events()[token_ix];
            let (name, ref_span) = ((pack.shape_name)(&token.text), token.span());
            st.minted[token_ix].var_read = Some(out.var_reads.len());
            let expr = expr_on(ad, &mut st.minted, out, e);
            out.var_reads.push(crate::build::query_extract::VarRead {
                name: name.clone(),
                scope: cur_scope,
                span,
                token: ref_span,
                expr,
                written: false,
                arg_keys: super::members::call_labels(ad, e.match_id),
            });
            out.witnesses.push(skeleton_witness(
                WitnessAttachment::Expr(span),
                "skeleton",
                WitnessPayload::Edge(WitnessAttachment::Variable {
                    name,
                    scope: cur_scope,
                }),
                span,
            ));
        }
        Capture::Flow(FlowCap::Escape) => {
            // Whoever the value is handed to may write any key of it, from
            // here on.
            out.key_writes.push((e.span(), crate::model::file_analysis::KeyWrite {
                var_text: (pack.shape_name)(&e.text),
                key: WriteKey::Unknown,
                path: Vec::new(),
                scope: cur_scope,
                span: Span { start: e.start, end: e.start },
                rhs: None,
                replaces: false,
                written_by: None,
            }));
        }
        Capture::Receiver => {
            let expr = expr_on(ad, &mut st.minted, out, e);
            out.receivers.push((cur_scope, e.span(), expr));
        }
        Capture::Expr(ExprCap::ReturnValue) => {
            // The returned expression's own general-rule witness (literal
            // / var-read / member / call — whichever matched this same
            // node) already carries its type; this just records the site
            // (scope + span) so `into_file_analysis` can chain the enclosing
            // function's `Symbol` onto it when undeclared.
            out.return_sites.push((cur_scope, e.span()));
        }
        Capture::Expr(ExprCap::ReturnClass) => {
            if !e.text.is_empty() {
                out.class_returns.push((cur_scope, e.span(), e.text.to_string()));
            }
        }
        Capture::Flow(FlowCap::Target) => {
            let name = (pack.shape_name)(&e.text);
            let (at, resets) = written_at(ad, &f.unpacks, e);
            // Record the declared-type text keyed by (var, DECLARING scope)
            // for the token-less optional-engagement narrowing. cur_scope is
            // only known here (scopes mint during this walk).
            let mut declared = Declared::default();
            let documented = ad.on(e).find_map(|t| match t.cap {
                Capture::DocParam(collects) => Some(collects),
                Capture::DocVar => Some(Collects::One),
                _ => None,
            });
            if documented.is_some() {
                let own = ad.on_ixs(e).find_map(|i| st.minted[i].doc.as_ref()?.var(&name));
                let says = own.or_else(|| st.docs.get(&cur_scope)?.param(&name));
                declared.says = says.map(|t| Written::of(t.clone(), || enclosing.clone()));
            }
            if let Some((annot, ..)) = ad.annot_in_match(e.match_id) {
                for &scope in &target_scopes {
                    st.narrowing.annot_text_by_var.insert(((pack.shape_name)(&e.text), scope), annot.text.to_string());
                }
                declared.under = Written::read(pack, &annot.text, || enclosing);
            }
            let space = ad.on(e).find_map(|t| match t.cap {
                Capture::Space { id, .. } => Some(id),
                _ => None,
            });
            let constant = ad.on(e).any(|t| t.cap == Capture::Mark(MarkCap::Constant));
            let claimed = source_value_span(ad, e.match_id).and_then(|of| claimed_write(st, e, of));
            let target = Target { name, scopes: target_scopes, at, resets, token: e.span(), ix, declared, documented, space, constant, claimed };
            st.flow.flow_targets.insert(e.match_id, target);
        }
        Capture::Flow(FlowCap::Unbind) => {
            let name = (pack.shape_name)(&e.text);
            let at = ad.in_match(e.match_id, Capture::Flow(FlowCap::Lasts)).map_or(e.end, |n| n.end);
            reset(&mut out.witnesses, name.clone(), cur_scope, at);
            out.witnesses.push(Witness {
                attachment: WitnessAttachment::Variable { name: name.clone(), scope: cur_scope },
                source: WitnessSource::Builder(crate::model::witnesses::RESET_SOURCE.into()),
                payload: WitnessPayload::Unbind,
                span: Span { start: at, end: at },
            });
            f.flow_rebinds.push((name, cur_scope, at, ix));
        }
        Capture::Flow(FlowCap::Rebind) => {
            let (at, resets) = written_at(ad, &f.unpacks, e);
            if resets {
                reset(&mut out.witnesses, (pack.shape_name)(&e.text), cur_scope, at);
            }
            if let Some(payload) = inflow(ad, &f.unpacks, &mut out.witnesses, e) {
                // With no write node the variable holds its value through
                // its scope: a comprehension's is read before the `for` that
                // binds it.
                let at = match resets {
                    true => at,
                    false => out.scopes[cur_scope.0 as usize].span.start,
                };
                let of = handed(e);
                let payload = match claimed_write(st, e, of) {
                    Some(said) => {
                        // A slot is an expression of its own already.
                        if payload != WitnessPayload::Edge(WitnessAttachment::Expr(of)) {
                            st.out.witnesses.push(skeleton_witness(WitnessAttachment::Expr(of), "inflow", payload, of));
                        }
                        WitnessPayload::Edge(WitnessAttachment::Expr(said))
                    }
                    None => payload,
                };
                st.out.witnesses.push(Witness {
                    attachment: WitnessAttachment::Variable { name: (pack.shape_name)(&e.text), scope: cur_scope },
                    source: WitnessSource::Builder("inflow".into()),
                    payload,
                    span: Span { start: at, end: at },
                });
            }
            st.flow.flow_rebinds.push(((pack.shape_name)(&e.text), cur_scope, at, ix));
        }
        Capture::Flow(cap @ (FlowCap::Unpack | FlowCap::UnpackKeys)) => {
            // The target's own value is what flows into it, and each target
            // in it reads its slot of that.
            let lands = Some(written_at(ad, &f.unpacks, e)).filter(|w| w.1).map(|w| w.0);
            if let Some(payload) = inflow(ad, &f.unpacks, &mut out.witnesses, e) {
                out.witnesses.push(skeleton_witness(WitnessAttachment::Expr(e.span()), "inflow", payload, e.span()));
            }
            f.unpacks.insert(e.site, Unpacking { lands, next: 0, past_rest: false, by_key: cap == FlowCap::UnpackKeys });
        }
        // A place's slot is counted here, where the walk is; the write is
        // stated once every read it goes through is in (`finish`).
        Capture::Flow(FlowCap::Place) if ad.in_match(e.match_id, Capture::Flow(FlowCap::Slots)).is_some() => {
            inflow(ad, &f.unpacks, &mut out.witnesses, e);
        }
        Capture::Flow(FlowCap::SlotNext) => {
            // Counted as the walk passes them, so a position nothing takes
            // (`[, $b]`) still counts and no target lists its siblings.
            let holder = ad.in_match(e.match_id, Capture::Flow(FlowCap::Slots));
            if let Some(u) = holder.and_then(|h| f.unpacks.get_mut(&h.site)) {
                u.next += 1;
            }
        }
        Capture::Flow(FlowCap::SlotRest) => {
            // Its name holds a list of any of the values: which ones the
            // elements beside it take is not said.
            let holder = ad.in_match(e.match_id, Capture::Flow(FlowCap::Slots));
            if let Some((holder, u)) = holder.and_then(|h| Some((h, f.unpacks.get_mut(&h.site)?))) {
                let step = crate::model::witnesses::ProjectionStep::Element;
                let payload = WitnessPayload::Projected { base: WitnessAttachment::Expr(holder.span()), step };
                out.witnesses.push(skeleton_witness(WitnessAttachment::Expr(e.span()), "inflow", payload, e.span()));
                u.past_rest = true;
            }
        }
        Capture::AnonAggMember => {
            // A field typed by an anonymous aggregate: its members are
            // flattened onto the enclosing named container, so the field's
            // own type IS that container (the anon hop is identity) —
            // `u->data.ping` types `u->data` as U and finds `ping` there.
            // TypeName (not ClassName) so a typedef'd container chases.
            // It is the field's declared type, so a write never retypes it,
            // and the declaring token's fact (`decl_facts`), so a
            // flattened member of the same name (redis `struct { … *lp; }
            // lp;`) never takes it.
            if let Some(owner) = &st.package {
                let name = (pack.shape_name)(&e.text);
                let w = Witness {
                    attachment: WitnessAttachment::Variable { name: name.clone(), scope: cur_scope },
                    source: WitnessSource::Builder("declared_type".into()),
                    payload: WitnessPayload::Bound {
                        ty: crate::model::witnesses::BoundType::Edge(WitnessAttachment::TypeName(owner.clone())),
                        // The member holds the container itself, so nothing
                        // converts and nothing narrows past it either way.
                        evidence: crate::model::witnesses::Evidence::Declared(st.pack.annot_enforcement),
                        extent: crate::model::witnesses::Extent::Slot,
                    },
                    span: Span { start: e.start, end: e.start },
                };
                out.decl_facts.push((cur_scope, e.start, name, w));
            }
        }
        Capture::Domain(DomainCap::Slot) => {
            // A field slot used against a typed value — one domain-typing
            // site. The value is its match's `@domain.value`; its enum
            // resolves cross-file at query time. The span is the SLOT's, so a
            // find-references on the enum surfaces the field's own uses.
            // Only an identifier-shaped operand can name an enumerator, so
            // anything else (a literal, arithmetic, a call — the capture is
            // ungated) is the empty sentinel: it stays a SITE
            // (counter-evidence in the coherence vote's denominator) without
            // persisting arbitrary expression text.
            if let Some(value) = ad.in_match(e.match_id, Capture::Domain(DomainCap::Value)) {
                out.domain_sites.push(crate::model::file_analysis::DomainSite {
                    slot: (pack.shape_name)(&e.text),
                    value: if is_identifier_text(&value.text) { value.text.to_string() } else { String::new() },
                    slot_span: e.span(),
                });
            }
        }
        Capture::Obs(obs) => {
            // Usage-site evidence: a mono-typed operator observes
            // its operand. Same Observation payloads the Perl
            // walker emits; the fold is the production one. It holds from
            // the site to the end of the innermost `@ctl` arm around it inside
            // its scope, else to the end of the scope, cut at the next
            // rebind like a guard's narrowing.
            let site = e.span();
            let scope = out.scopes[cur_scope.0 as usize].span;
            let before = |a: Point, b: Point| (a.row, a.column) < (b.row, b.column);
            // Arms nest, so the innermost around the site is the smallest
            // holding it; an arm that opens outside the scope holds the
            // whole scope, and so does every arm beneath it.
            let end = ad
                .around(e)
                .map(|a| &ad.events()[a])
                .filter(|a| matches!(a.cap, Capture::Ctl(c) if c.is_arm() || c == CtlCap::BranchLater))
                .min_by_key(|a| ad.width(a))
                .filter(|a| !before(a.start, scope.start))
                .map_or(scope.end, |a| a.end);
            f.observations.push((
                (pack.shape_name)(&e.text),
                cur_scope,
                obs.observation(),
                Span { start: site.start, end },
            ));
        }
        Capture::Expr(ExprCap::Call) => {
            let expr = expr_on(ad, &mut st.minted, out, e);
            // A call's VALUE is an `Invoke` of its callee, minted in
            // `into_file_analysis`, where the symbol table resolves a free
            // callee (`docs/adr/calls-are-invokes.md`). Record the site and
            // mark its span as value-producing so an enclosing `auto x =
            // f(..)` flow edge targets it. A member call (`recv.m(..)`)
            // carries its receiver, the `@member.recv` of the same match.
            let in_match = |cap: Capture| ad.in_match(e.match_id, cap);
            // A callee named by its spelling (`ns::f(..)`) resolves by
            // that spelling only under a use-map (`function_identity`);
            // elsewhere a free callee's lookup does not read it yet, and it
            // mints no call value (`docs/adr/calls-are-invokes.md`).
            let callee = in_match(Capture::Ref(RefCap::Call))
                .filter(|_| pack.names.use_map_sep().is_some() || in_match(Capture::RefSpelled).is_none())
                .map(|x| (x, None))
                .or_else(|| {
                    let name = in_match(Capture::Ref(RefCap::MemberCall))?;
                    let recv = in_match(Capture::Member(MemberCap::Recv))?;
                    Some((name, Some(recv)))
                });
            if let Some(callable) = in_match(Capture::Expr(ExprCap::Callee)) {
                let receiver = in_match(Capture::Member(MemberCap::Recv));
                let receiver_expr = receiver.map(|r| expr_on(ad, &mut st.minted, out, r));
                let args = super::members::call_args(ad, &mut st.minted, out, e.match_id);
                out.call_sites.push(crate::build::query_extract::CallSite {
                    span: e.span(),
                    expr,
                    callee_expr: None,
                    callee: String::new(),
                    callee_at: callable.start,
                    receiver: receiver.map(Event::span),
                    receiver_expr,
                    scope: cur_scope,
                    args,
                    calls: Calls::Held(callable.span()),
                });
            } else if let Some((token, recv)) = callee {
                let callee_expr = expr_on(ad, &mut st.minted, out, token);
                let receiver_expr = recv.map(|recv| expr_on(ad, &mut st.minted, out, recv));
                let receiver = recv.map(Event::span);
                // the callee as the match spells it, as its reference reads it
                let written = in_match(Capture::RefSpelled).map_or(&token.text, |s| &s.text);
                let (callee, callee_at) = ((pack.shape_name)(written), token.start);
                let span = e.span();
                let args = super::members::call_args(ad, &mut st.minted, out, e.match_id);
                out.call_sites.push(crate::build::query_extract::CallSite {
                    span,
                    expr,
                    callee_expr: Some(callee_expr),
                    callee,
                    callee_at,
                    receiver,
                    receiver_expr,
                    scope: cur_scope,
                    args,
                    calls: match in_match(Capture::Member(MemberCap::Forward)) {
                        Some(_) => Calls::Forward,
                        None => Calls::Named,
                    },
                });
            }
        }
        Capture::Expr(ExprCap::Construct) => {
            // The site calls the constructor on the class its receiver
            // names, and the call's own reference sits on that token: it
            // spells the class, so the class's own reference keeps the
            // token for the cursor and for a class rename. Which member is
            // the constructor is the class's `@mark.constructor` flag, asked
            // where the class is in hand; the token names only the class.
            if let Some(recv) = ad.in_match(e.match_id, Capture::Member(MemberCap::Recv)) {
                let span = e.span();
                let args = super::members::call_args(ad, &mut st.minted, out, e.match_id);
                let arg_count = args.as_ref().map(|a| super::members::places(a));
                let recv_expr = expr_on(ad, &mut st.minted, out, recv);
                let expr = expr_on(ad, &mut st.minted, out, e);
                out.call_sites.push(crate::build::query_extract::CallSite {
                    span,
                    expr,
                    callee_expr: None,
                    callee: recv.text.to_string(),
                    callee_at: recv.start,
                    receiver: Some(recv.span()),
                    receiver_expr: Some(recv_expr),
                    scope: cur_scope,
                    args,
                    calls: Calls::Constructor,
                });
                let receiver = match recv.payload.as_deref() {
                    Some(Payload::Recv(i)) => Some(ad.receiver(recv, i.clone(), recv_expr)),
                    _ => None,
                };
                out.refs.push(SkelRef {
                    kind: RefCap::MemberCall,
                    name: recv.text.to_string(),
                    start: recv.start,
                    end: recv.end,
                    scope: cur_scope,
                    receiver,
                    member_op: None,
                    arg_count,
                    constructs: true,
                    spaces: None,
                    qualifier: None,
                    spelled: None,
                    access: crate::model::file_analysis::AccessKind::Read,
                    arg_keys: super::members::call_labels(ad, e.match_id),
                });
            }
        }
        Capture::Expr(ExprCap::Class) => {
            // The value is the class the match's receiver token names.
            let recv = ad.of_match(e.match_id).find(|x| matches!(x.cap, Capture::NamedReceiver(_)));
            if let Some(recv) = recv {
                let span = e.span();
                out.witnesses.push(skeleton_witness(
                    WitnessAttachment::Expr(span),
                    "skeleton-class",
                    WitnessPayload::Edge(WitnessAttachment::Expr(recv.span())),
                    span,
                ));
            }
        }
        Capture::Expr(ExprCap::Drill) => {
            let base = ad.in_match(e.match_id, Capture::Drill(DrillCap::Base));
            let read = base.and_then(|base| drilled(ad, e.match_id, base));
            if let Some(read) = read {
                out.witnesses.push(skeleton_witness(WitnessAttachment::Expr(e.span()), "skeleton-drill", read, e.span()));
            }
        }
        Capture::Expr(ExprCap::Wrapper) => {
            // A wrapper's value is its content's: an edge, so a source or
            // receiver written in parens reads what it wraps.
            if let Some(inner) = ad.in_match(e.match_id, Capture::Expr(ExprCap::WrapperInner)) {
                out.witnesses.push(skeleton_witness(
                    WitnessAttachment::Expr(e.span()),
                    "skeleton",
                    WitnessPayload::Edge(WitnessAttachment::Expr(inner.span())),
                    e.span(),
                ));
            }
        }
        Capture::Expr(ExprCap::Choice) => {
            // The value is the fold of its arms, read through one edge
            // however many matches describe them.
            if f.choices.insert(e.site) {
                let arms = WitnessPayload::Edge(WitnessAttachment::BranchArm(e.span()));
                out.witnesses.push(skeleton_witness(WitnessAttachment::Expr(e.span()), "branch_arm", arms, e.span()));
            }
        }
        Capture::Expr(ExprCap::Throw) => {
            use crate::model::witnesses::{Effect, Ends};
            let throws = WitnessPayload::Effect(Effect::Ends(Ends::UNWINDS));
            out.witnesses.push(skeleton_witness(WitnessAttachment::Expr(e.span()), "leave", throws, e.span()));
        }
        Capture::Expr(ExprCap::ChoicePart(part)) => {
            use crate::build::query_extract::vocab::ChoicePart;
            use crate::model::witnesses::{tags, FactValue, ProjectionStep, Unstripped};
            let Some(choice) = ad.in_match(e.match_id, Capture::Expr(ExprCap::Choice)) else { return };
            let arms = WitnessAttachment::BranchArm(choice.span());
            let value = WitnessAttachment::Expr(e.span());
            let mut arm = |source: &str, payload| out.witnesses.push(skeleton_witness(arms.clone(), source, payload, e.span()));
            match part {
                ChoicePart::Arm => arm("branch_arm", WitnessPayload::Edge(value)),
                ChoicePart::Set => {
                    let set = ProjectionStep::Defined(Unstripped::Itself);
                    arm("branch_arm", WitnessPayload::Projected { base: value, step: set });
                }
                ChoicePart::Floor => {
                    let family = tags::FACT_SHORT_CIRCUIT;
                    arm(family, WitnessPayload::Fact { family: family.into(), key: String::new(), value: FactValue::Bool(true) });
                    arm("fallback_arm", WitnessPayload::Edge(value));
                }
            }
        }
        Capture::Expr(ExprCap::Member) => {
            // A member read's value is the receiver's slot of that name:
            // a `ValueHop` dispatched on the receiver's type at query time,
            // so a chain (`a.b.c`) hops through each receiver's own `Expr`.
            let in_match = |cap: Capture| ad.in_match(e.match_id, cap);
            if let (Some(name_ix), Some(recv)) =
                (ad.in_match_ix(e.match_id, Capture::Ref(RefCap::MemberValue)), in_match(Capture::Member(MemberCap::Recv)))
            {
                let name = &ad.events()[name_ix];
                let span = e.span();
                let member = (pack.shape_name)(&name.text);
                // The namespaces the member token's `@space.*` captures
                // state; untagged, where a value read lands.
                let spaces = super::refs::space_ask(ad.on(name))
                    .unwrap_or(crate::model::file_analysis::SpaceAsk::only(pack.member_spaces.values));
                st.minted[ix].projects = Some(Box::new(MemberRead {
                    receiver: recv.span(),
                    member: member.clone(),
                    token: name_ix,
                    row: out.member_reads.len(),
                    spaces,
                }));
                let expr = expr_on(ad, &mut st.minted, out, e);
                let receiver_expr = expr_on(ad, &mut st.minted, out, recv);
                out.member_reads.push(crate::build::query_extract::MemberRead {
                    span,
                    expr,
                    receiver: recv.span(),
                    receiver_expr,
                    member: member.clone(),
                    token: name.span(),
                    written: false,
                });
                out.witnesses.push(skeleton_witness(
                    WitnessAttachment::Expr(span),
                    "skeleton-member",
                    WitnessPayload::Projected {
                        base: WitnessAttachment::Expr(recv.span()),
                        step: crate::model::witnesses::ProjectionStep::ValueHop { member, spaces },
                    },
                    span,
                ));
            }
        }
        Capture::NamedReceiver(names) => {
            // Which class the token names is answered once the use-map and
            // the callables' owners are in (`into_file_analysis`).
            let expr = expr_on(ad, &mut st.minted, out, e);
            out.receiver_sites.push(crate::build::query_extract::ReceiverSite {
                span: e.span(),
                expr,
                scope: cur_scope,
                names,
                text: e.text.to_string(),
                object: ad.in_match(e.match_id, Capture::Ref(RefCap::Receiver)).is_some(),
            });
        }
        // The assignment node anchors its pattern; its target and source
        // carry the meaning.
        Capture::Flow(FlowCap::Assign) => {}
        _ => {}
    }
}

/// Container literals → `Composite` witnesses over their entries' own
/// `Expr` edges, so a literal costs one edge per entry and no type until it
/// is read. Each match on a `@expr.shape` node is one entry; a value one
/// match keys and another doesn't is keyed.
pub(super) fn emit_shapes(st: &mut ExtractState) {
    use crate::model::witnesses::{Composite, ListEntry, ProjectionStep};
    let ad = st.adorned;
    let keys_positions = st.pack.lattice.holds(crate::model::file_analysis::Subsumption::ListIntoMap);
    let mut seen = std::collections::HashSet::new();
    for e in ad.events() {
        let Capture::Expr(ExprCap::Shape(kind)) = e.cap else { continue };
        if !seen.insert(e.site) {
            continue;
        }
        // (start of the entry, entry)
        let mut entries: Vec<(Point, Entry)> = Vec::new();
        let mut keyed: HashMap<crate::cst::NodeId, String> = HashMap::new();
        for mid in ad.on(e).filter(|s| matches!(s.cap, Capture::Expr(ExprCap::Shape(_)))).map(|s| s.match_id) {
            let part = |cap: ShapeCap| ad.in_match(mid, Capture::Shape(cap));
            let value = part(ShapeCap::Value);
            let entry = if let Some(v) = part(ShapeCap::Each) {
                Entry::Each(part(ShapeCap::EachKey).map(|k| k.span()), v.span())
            } else if let Some(el) = part(ShapeCap::Element) {
                Entry::Element(el.span())
            } else if let (Some(sp), Some(v)) = (part(ShapeCap::Spread), value) {
                Entry::Spread(sp.span(), v.span())
            } else if let (Some(_), Some(v)) = (part(ShapeCap::Concat), value) {
                Entry::Concat(v.span())
            } else if let (Some(m), Some(v)) = (part(ShapeCap::Merge), value) {
                Entry::Merge(m.span(), v.span())
            } else if let Some(v) = value {
                if let Some(k) = part(ShapeCap::Key) {
                    keyed.insert(v.site, k.text.to_string());
                }
                Entry::Value(v.site, v.span())
            } else {
                continue;
            };
            let at = match &entry {
                Entry::Element(s) | Entry::Value(_, s) => s.start,
                Entry::Each(k, v) => k.unwrap_or(*v).start,
                Entry::Spread(s, _) => s.start,
                Entry::Concat(s) => s.start,
                Entry::Merge(m, _) => m.start,
            };
            entries.push((at, entry));
        }
        entries.sort_by_key(|(at, _)| *at);
        entries.dedup_by(|a, b| a.1 == b.1);
        let span = e.span();
        let expr = |s: Span| WitnessAttachment::Expr(s);
        let any_keyed = entries.iter().any(|(_, en)| matches!(en, Entry::Value(..) | Entry::Merge(..)));
        let each = entries.iter().find_map(|(_, en)| match en {
            Entry::Each(k, v) => Some((*k, *v)),
            _ => None,
        });
        let payload = if let Some((k, v)) = each {
            // A comprehension makes any number of entries alike.
            WitnessPayload::Composite(Box::new(Composite::Each {
                key: k.map(expr),
                value: expr(v),
                form: crate::model::file_analysis::ListForm::Ref,
            }))
        } else if entries.is_empty() {
            // An empty literal is the empty container: writes grow it, an
            // escape opens it. Where a list is a map, the empty map is the
            // empty list a key write makes a map.
            use crate::model::file_analysis::ListForm;
            WitnessPayload::from(match kind {
                ShapeKind::List => StatedType::tuple_of(Vec::new(), ListForm::Ref),
                ShapeKind::Map => StatedType::empty_map(ListForm::Ref, &st.pack.lattice),
            })
        } else if entries.iter().all(|(_, en)| matches!(en, Entry::Concat(_))) {
            let parts = entries
                .iter()
                .filter_map(|(_, en)| match en {
                    Entry::Concat(s) => Some(expr(*s)),
                    _ => None,
                })
                .collect();
            WitnessPayload::Composite(Box::new(Composite::Concat(parts)))
        } else if !any_keyed {
            let parts = entries
                .iter()
                .map(|(_, en)| match en {
                    Entry::Element(s) | Entry::Concat(s) => ListEntry::one(expr(*s)),
                    Entry::Spread(outer, inner) => {
                        st.out.witnesses.push(skeleton_witness(
                            expr(*outer),
                            "skeleton-shape",
                            WitnessPayload::Projected { base: expr(*inner), step: ProjectionStep::Splice },
                            *outer,
                        ));
                        ListEntry { value: expr(*outer), gives: crate::model::file_analysis::EntryGives::List }
                    }
                    Entry::Value(..) | Entry::Merge(..) | Entry::Each(..) => unreachable!("a keyed entry makes a map"),
                })
                .collect();
            WitnessPayload::Composite(Box::new(Composite::Array(parts)))
        } else {
            // A positional entry is keyed by the next index where a list is
            // a map (PHP: one past the greatest integer key so far);
            // elsewhere the keys it leaves out open the shape.
            use crate::model::witnesses::HashPart;
            let mut parts: Vec<HashPart> = Vec::new();
            let mut next: Option<i64> = Some(0);
            for (_, en) in &entries {
                match en {
                    Entry::Each(..) => unreachable!("a comprehension is its own payload"),
                    Entry::Value(site, v) => match keyed.get(site) {
                        Some(k) => {
                            if let (Ok(n), Some(at)) = (k.parse::<i64>(), next) {
                                next = Some(at.max(n + 1));
                            }
                            parts.push(HashPart::Key(k.clone(), expr(*v)));
                        }
                        None => parts.push(HashPart::Open),
                    },
                    // A positional entry takes the next index, while one is
                    // known.
                    Entry::Element(s) if keys_positions => match next {
                        Some(at) => {
                            parts.push(HashPart::Key(at.to_string(), expr(*s)));
                            next = Some(at + 1);
                        }
                        None => parts.push(HashPart::Open),
                    },
                    Entry::Element(_) | Entry::Concat(_) => parts.push(HashPart::Open),
                    // What a spread holds merges in; past one that may hold
                    // positions, the next index is unknown.
                    Entry::Spread(_, v) | Entry::Merge(_, v) => {
                        parts.push(HashPart::Spread { of: expr(*v), past: 0 });
                        next = None;
                    }
                }
            }
            WitnessPayload::Composite(Box::new(Composite::Hash { parts, form: crate::model::file_analysis::ListForm::Ref }))
        };
        st.out.witnesses.push(skeleton_witness(expr(span), "skeleton-shape", payload, span));
    }
}

/// One entry of a container literal.
#[derive(Debug, PartialEq)]
enum Entry {
    Element(Span),
    /// A value (its node and span), keyed where a match names its key.
    Value(crate::cst::NodeId, Span),
    /// The spread node and the collection it spreads.
    Spread(Span, Span),
    /// An entry of a concatenation (R's `c(...)`): its values.
    Concat(Span),
    /// The merge node and the map it merges.
    Merge(Span, Span),
    /// A comprehension's entry (its key, where it makes a map, and value).
    Each(Option<Span>, Span),
}

/// Join flow captures into value-flow edges, then lower the edges to
/// Variable witnesses.
pub(super) fn finish(st: &mut ExtractState) {
    let ad = st.adorned;
    let f = &mut st.flow;
    let out = &mut st.out;
    let classes = &st.scopes;
    // A read on a token an assignment writes denotes the place written.
    for (ix, e) in ad.events().iter().enumerate() {
        if let Some(row) = st.minted[ix].var_read {
            out.var_reads[row].written = ad.on_ixs(e).any(|on| st.minted[on].assigned);
        }
    }
    // A class/struct DATA MEMBER is visible throughout its class body
    // regardless of declaration order (C++ member lookup is not sequential:
    // a method reads a field declared later in a `private:` section below
    // it). The type-witness temporal filter is position-based — it admits a
    // witness only at/after its span — so a zero-width witness pinned to the
    // field's decl point would be REJECTED for every read textually above it.
    // The field's declared bound is a slot's (`Extent::Slot`), in force
    // wherever it is asked; it is spanned to its class body so the type
    // fold's position filter, which reads it as "bound before", admits it
    // class-wide too. Locals keep their decl-point span (flow narrowing is
    // sequential and correct for them).
    // Scopes are pushed in id order (`id = ScopeId(scopes.len())`), so a
    // ScopeId indexes its own scope directly.
    let field_scope_span: HashMap<(String, ScopeId), Span> = out
        .symbols
        .iter()
        .filter(|s| s.kind == DefCap::Field)
        .filter_map(|s| out.scopes.get(s.scope.0 as usize).map(|sc| ((s.name.clone(), s.scope), sc.span)))
        .collect();
    // A write of a name some earlier def declares replaces its value.
    let reassigns = |minted: &[Minted], token: usize| ad.on_ixs(&ad.events()[token]).any(|on| minted[on].reassigns);
    // Each edge with the declaration its target token makes, if it makes
    // one: the scope, token and name its facts are filed by, the member or
    // constant they attach to, and whether it declares a constant.
    let mut edges: Vec<(crate::model::file_analysis::FlowEdge, Option<(ScopeId, Point, String, WitnessAttachment, bool)>)> =
        Vec::new();
    // A variable passed to a call holds past it what the call leaves in it,
    // in a language whose parameters can be the caller's own variables.
    // Where a store of the variable lands as the call ends (`$x = f($x)`),
    // nothing reads what the call left.
    let mut read_at: Vec<Option<usize>> = vec![None; out.exprs as usize];
    for (row, r) in out.var_reads.iter().enumerate() {
        read_at[r.expr.index()] = Some(row);
    }
    let own: std::collections::HashSet<_> = out.receivers.iter().map(|(_, _, expr)| *expr).collect();
    let lists = ad.by_match().filter(|e| e.cap == Capture::Edit(EditCap::List));
    let edited: std::collections::HashSet<_> = lists.filter_map(|e| st.minted[ad.on_ixs(e).start].expr).collect();
    use crate::model::file_analysis::{variable_lookup_chain, write_lookup_chain};
    let stored: std::collections::HashSet<_> = f.flow_targets.values().filter(|t| t.resets).map(|t| (t.name.clone(), t.at)).collect();
    let declared: std::collections::HashSet<(ScopeId, &str)> =
        out.symbols.iter().filter(|s| s.kind.sym_kind() == crate::model::file_analysis::SymKind::Variable).map(|s| (s.scope, s.name.as_str())).collect();
    // A body that took a copy (`fn() => f($x)`) writes the copy.
    let writes_what_it_reads = |scopes: &[crate::model::file_analysis::Scope], read: &crate::build::query_extract::VarRead| {
        let home = variable_lookup_chain(scopes, read.scope, &read.name).scopes().find(|&s| declared.contains(&(s, read.name.as_str())));
        home.is_none_or(|home| write_lookup_chain(scopes, read.scope, &read.name).scopes().any(|s| s == home))
    };
    for site in out.call_sites.iter_mut().filter(|_| st.by_reference) {
        if matches!(site.calls, Calls::Held(_)) {
            continue;
        }
        for arg in site.args.iter_mut().flatten().filter(|a| a.spread.is_none() && !own.contains(&a.value) && !edited.contains(&a.value)) {
            let Some(read) = read_at[arg.value.index()].map(|row| &out.var_reads[row]) else { continue };
            if stored.contains(&(read.name.clone(), site.span.end)) || !writes_what_it_reads(&out.scopes, read) {
                continue;
            }
            let at = Span { start: arg.span.start, end: site.span.end };
            arg.comes_back = Some(at);
            reset(&mut out.witnesses, read.name.clone(), read.scope, at.end);
            let edge = crate::model::file_analysis::FlowEdge {
                target_name: read.name.clone(),
                target_scope: read.scope,
                target_at: at.end,
                target_token: None,
                source: at,
                extraction: crate::model::file_analysis::Extraction::HeldOr,
                reassigns: true,
            };
            edges.push((edge, None));
        }
    }
    // Match-id order (deterministic) — two captures targeting the same
    // `Variable{name, scope}` slot land witnesses in this order, and the
    // latest wins.
    let targets = f.flow_targets.iter().flat_map(|(&mid, t)| t.scopes.iter().map(move |scope| (mid, t, scope)));
    // A member's or constant's declaration facts are its declaring token's
    // (`SkeletonAnalysis::decl_facts`): `into_file_analysis` lowers
    // them to the place of the symbol that token declares. Their fallback
    // attachment is the member, owned by the class its scope names — the one
    // the declaring symbol is filed under (`defs::handle`).
    for (mid, Target { name, at, resets, token, ix, declared, documented, space, constant, claimed, .. }, scope) in targets {
        let owner = classes.class_of(*scope).filter(|_| field_scope_span.contains_key(&(name.clone(), *scope)));
        let decl = (owner.is_some() || *constant).then(|| (*scope, token.start, name.clone()));
        let declares = decl.is_some();
        let var = match owner {
            Some(owner) => {
                let space = st.pack.member_spaces.of_decl(crate::model::file_analysis::SymKind::Field, *space);
                WitnessAttachment::holds_of(owner, space, name.clone())
            }
            _ => WitnessAttachment::Variable { name: name.clone(), scope: *scope },
        };
        // A data member's write in its class body is its initializer, not a
        // step in a sequence: its declared type holds class-wide, so nothing
        // there retires it.
        if *resets && !field_scope_span.contains_key(&(name.clone(), *scope)) {
            reset(&mut out.witnesses, name.clone(), *scope, *at);
        }
        // Class-wide extent for a data member; the sequential decl point for a
        // local (see `field_scope_span`).
        let annot_span = field_scope_span
            .get(&(name.clone(), *scope))
            .copied()
            .unwrap_or(Span { start: *at, end: *at });
        let annot = ad.annot_in_match(mid);
        let documented = documented.filter(|_| declared.says.is_some());
        // A parameter's documentation types what a call passes it, as its
        // annotation does.
        let extent = annot.map(|(_, extent, _)| extent).or(documented.map(|_| crate::model::witnesses::Extent::Entry));
        let collects = annot.map(|(.., collects)| collects).or(documented);
        if let (Some(extent), Some(collects)) = (extent, collects) {
            let nullable = [annot.map(|(t, ..)| t), Some(&ad.events()[*ix])].into_iter().flatten().any(|t| super::defs::takes_null(ad, t));
            // `auto`/`void` name nothing and state no bound
            // (`BoundType::declared`).
            let read = |written: &Option<Written>| {
                let t = written.clone()?.value(out, st.pack, annot_span.start)?;
                Some(if nullable { t.maybe_undef() } else { t })
            };
            // A variadic holds what it collects: a list of the places, a map
            // of the names.
            let collected = |t: StatedType| match collects {
                Collects::One => t,
                Collects::Places => StatedType::list_of(t, crate::model::file_analysis::ListForm::Ref),
                Collects::Names => StatedType::map_of(StatedType::string(), t, crate::model::file_analysis::ListForm::Ref),
            };
            let annot_type = read(&declared.under).map(collected);
            let says = read(&declared.says).map(collected);
            if let (Some(t), true) = (&annot_type, field_scope_span.contains_key(&(name.clone(), *scope))) {
                out.field_types.push((name.clone(), *scope, t.clone()));
            }
            let is_field = field_scope_span.contains_key(&(name.clone(), *scope));
            // What the call is held to, whatever a comment says the value is.
            let refuses = st.pack.annot_enforcement == crate::model::witnesses::Enforcement::Checked;
            if let (Some(t), true, false) = (&annot_type, refuses && collects == Collects::One, is_field) {
                out.taken_types.push((name.clone(), *scope, t.clone()));
            }
            #[cfg(any(test, feature = "php"))]
            if let Some(gives) = st.generic.get(scope).filter(|_| is_field).and_then(|class| declared.on_the_object(out, st.pack, class, annot_span.start)) {
                out.field_gives.push((name.clone(), *scope, gives));
            }
            let unreadable = annot_type.is_none();
            let refines = says.is_some();
            let (says, under) = (crate::model::witnesses::BoundType::declared(says), crate::model::witnesses::BoundType::declared(annot_type));
            if let Some(ty) = crate::model::witnesses::BoundType::refined(says, under) {
                // A binding through a pointer or reference holds the
                // referent, whose type no write converts.
                let through_reference = ad.of_match(mid).any(|t| {
                    matches!(t.payload.as_deref(), Some(super::Payload::Deref(stack)) if !stack.is_empty())
                });
                // Nothing holds a value to what a comment says.
                let enforcement = match refines {
                    true => crate::model::witnesses::Enforcement::Advisory,
                    false => st.pack.annot_enforcement.of_binding(through_reference),
                };
                // A member declaration declares the slot.
                let extent = match is_field {
                    true => crate::model::witnesses::Extent::Slot,
                    false => extent,
                };
                let w = Witness {
                    attachment: var.clone(),
                    source: WitnessSource::Builder("declared_type".into()),
                    payload: WitnessPayload::Bound {
                        ty,
                        evidence: crate::model::witnesses::Evidence::Declared(enforcement),
                        extent,
                    },
                    span: annot_span,
                };
                match decl {
                    Some((scope, token, name)) => out.decl_facts.push((scope, token, name, w)),
                    None => out.witnesses.push(w),
                }
            } else if unreadable && is_field {
                // A data member declared with a type the pack cannot read
                // holds values of that type class-wide: an arm come back
                // untyped, so a lone null write elsewhere is no answer.
                let w = Witness {
                    attachment: var.clone(),
                    source: WitnessSource::Builder("declared_type".into()),
                    payload: WitnessPayload::Fact {
                        family: crate::model::witnesses::tags::FACT_UNTYPED_ARM.into(),
                        key: String::new(),
                        value: crate::model::witnesses::FactValue::Bool(true),
                    },
                    span: annot_span,
                };
                match decl {
                    Some((scope, token, name)) => out.decl_facts.push((scope, token, name, w)),
                    None => out.witnesses.push(w),
                }
            }
        }
        if let Some(target_span) = claimed.or_else(|| source_value_span(ad, mid)) {
            // Mint a value-flow edge (cpp init is `Whole`); the witness is its
            // lowering, so type inference sees the same `Variable → Edge(Expr)`
            // it always did — now with the source span kept for provenance.
            let edge = crate::model::file_analysis::FlowEdge {
                target_name: name.clone(),
                target_scope: *scope,
                target_at: *at,
                target_token: Some(*token),
                source: target_span,
                extraction: crate::model::file_analysis::Extraction::Whole,
                reassigns: reassigns(&st.minted, *ix),
            };
            let declares = declares.then(|| (*scope, token.start, name.clone(), var.clone(), *constant));
            edges.push((edge, declares));
        }
    }
    // A name a value flows into is written where the write lands; its token
    // denotes the place written.
    for (&mid, t) in &f.flow_targets {
        if source_value_span(ad, mid).is_some() {
            let expr = expr_on(ad, &mut st.minted, out, &ad.events()[t.ix]);
            out.place_writes.push(crate::build::query_extract::PlaceWrite { token: t.token, lands: t.at, expr });
        }
    }
    // A place is whatever its own read projects. A member read's target is
    // decided by its receiver's type, which only the assembled analysis
    // answers (`skeleton::settle_member_writes`). A name's place is its
    // binding, which `@flow.target` writes and rebinds; a place no read
    // projects (a call, a literal) takes nothing. The member token of a
    // projected place is written, not read, whether or not a value flows in
    // (a compound assignment states none: `$o->n += 1`), and once however
    // many patterns name it: a plain `=` is both a write and a write of a
    // value. The read and the references on its member token are marked
    // here, on their own rows.
    use crate::model::file_analysis::AccessKind;
    fn refs_on<'a>(ad: &'a Adorned, minted: &'a [Minted], token: usize) -> impl Iterator<Item = usize> + 'a {
        ad.on_ixs(&ad.events()[token]).filter_map(|i| minted[i].ref_row)
    }
    // A write to a part of a value is a delta on the place it goes
    // through: a variable's, once its binding is known, or a member's
    // slot, whose object only a reader can type.
    let values = st.pack.member_spaces.values;
    use crate::model::witnesses::WrittenValue;
    let part = |st_minted: &[Minted], out: &mut SkeletonAnalysis, at: &Event, tail: Vec<WriteKey>, lands: Point, value: Option<WrittenValue>, replaces: bool| {
        let Some((root, mut hops)) = part_path(ad, st_minted, at) else { return };
        hops.extend(tail);
        // A removal takes a part out of a container: a whole name it
        // leaves to `@flow.unbind`.
        if hops == [WriteKey::Remove] {
            return;
        }
        let Some((key, path)) = hops.split_first() else { return };
        let (key, path) = (key.clone(), path.to_vec());
        match root {
            PartRoot::Var(row) => {
                let read = &out.var_reads[row];
                out.key_writes.push((read.token, crate::model::file_analysis::KeyWrite {
                    var_text: read.name.clone(),
                    key,
                    path,
                    scope: read.scope,
                    span: Span { start: lands, end: lands },
                    rhs: value,
                    replaces,
                    written_by: None,
                }));
            }
            PartRoot::Member(receiver, member) => {
                let hops = std::iter::once(key).chain(path).collect();
                out.witnesses.push(skeleton_witness(
                    WitnessAttachment::SlotWrites { space: values, name: member },
                    "mutation_extension",
                    WitnessPayload::SlotWrite {
                        receiver: WitnessAttachment::Expr(receiver),
                        value: crate::model::witnesses::SlotValue::Extends(crate::model::witnesses::KeyExtension { hops, value, how: crate::model::witnesses::Lands::by_reference(replaces), weak: false, written_by: None }),
                    },
                    Span { start: lands, end: lands },
                ));
            }
        }
    };
    for place in ad.by_match().filter(|e| e.cap == Capture::Flow(FlowCap::Place)) {
        let stored = stored_value(ad, place);
        let value = stored.map(|v| WrittenValue::Of(WitnessAttachment::Expr(v)));
        let tail = ad.in_match(place.match_id, Capture::Flow(FlowCap::Remove)).map(|_| WriteKey::Remove).into_iter().collect();
        let flows = value.is_some();
        part(&st.minted, out, place, tail, written_at(ad, &f.unpacks, place).0, value, flows);
        if !ad.on_ixs(place).any(|i| st.minted[i].projects.is_some()) {
            continue;
        }
        let expr = expr_on(ad, &mut st.minted, out, place);
        let Some(read) = ad.on_ixs(place).filter_map(|i| st.minted[i].projects.as_deref()).last() else { continue };
        if !out.member_reads[read.row].written {
            out.member_reads[read.row].written = true;
            for row in refs_on(ad, &st.minted, read.token) {
                out.refs[row].access = AccessKind::Write;
            }
            out.place_writes.push(crate::build::query_extract::PlaceWrite {
                token: place.span(),
                lands: written_at(ad, &f.unpacks, place).0,
                expr,
            });
        }
        if let Some(value) = stored {
            out.member_writes.push(crate::build::query_extract::MemberWrite {
                receiver: read.receiver,
                member: read.member.clone(),
                spaces: read.spaces,
                value,
                place: expr,
            });
        }
    }
    // A call editing a list at an end: each value appended, in order, or
    // the slot taken off.
    for list in ad.by_match().filter(|e| e.cap == Capture::Edit(EditCap::List)) {
        let mid = list.match_id;
        // A computed or negative position may be the front.
        let at = ad.in_match(mid, Capture::Edit(EditCap::At)).and_then(|c| c.text.trim().parse().ok()).unwrap_or(0);
        let edits = [
            (EditCap::Append, WriteKey::Append),
            (EditCap::Prepend, WriteKey::Prepend),
            (EditCap::Shift, WriteKey::Shift),
            (EditCap::Pop, WriteKey::Pop),
            (EditCap::Extend, WriteKey::Extend),
            (EditCap::Insert, WriteKey::Insert(at)),
            (EditCap::Clear, WriteKey::Clear),
            (EditCap::Merge, WriteKey::Merge),
            (EditCap::Reorder, WriteKey::Reorder),
        ];
        let key = ad.in_match(mid, Capture::Edit(EditCap::Key));
        let keyed = |cap: EditCap| ad.in_match(mid, Capture::Edit(cap)).zip(key);
        let defaulted = keyed(EditCap::Default).map(|(c, k)| (vec![WriteKey::Default(k.text.to_string())], c.end));
        let removed = keyed(EditCap::Remove).map(|(c, k)| (vec![WriteKey::Hash(k.text.to_string()), WriteKey::Remove], c.end));
        let found = defaulted.or(removed).or_else(|| edits
            .into_iter()
            .find_map(|(k, key)| ad.in_match(mid, Capture::Edit(k)).map(|c| (vec![key], c.end))));
        let Some((tail, lands)) = found else { continue };
        let one = ad.in_match(mid, Capture::Edit(EditCap::Value)).map(|v| (v.end, WrittenValue::Of(WitnessAttachment::Expr(v.span()))));
        let value = one.or_else(|| {
            let list = ad.in_match(mid, Capture::Edit(EditCap::Values))?;
            Some((list.end, WrittenValue::ValuesOf(WitnessAttachment::Expr(list.span()))))
        });
        // An edit that adds says what it adds.
        if value.is_none() && matches!(tail.as_slice(), [WriteKey::Append | WriteKey::Prepend | WriteKey::Extend | WriteKey::Merge | WriteKey::Default(_)]) {
            continue;
        }
        // Each value lands where it is read, so two appended by one call
        // stand in order.
        let lands = value.as_ref().map_or(lands, |(end, _)| *end);
        // A removal stores nothing to replace with.
        let replaces = !WriteKey::removes(&tail);
        part(&st.minted, out, list, tail, lands, value.map(|(_, v)| v), replaces);
    }
    for init in ad.by_match().filter(|e| e.cap == Capture::Flow(FlowCap::Init)) {
        // A write that only fills an empty member.
        if let Some(read) = ad.on_ixs(init).filter_map(|i| st.minted[i].projects.as_deref()).last() {
            for row in refs_on(ad, &st.minted, read.token) {
                if out.refs[row].access == AccessKind::Write {
                    out.refs[row].access = AccessKind::WriteIfUnset;
                }
            }
        }
    }
    // Bind-shape rebinds (loop vars): no inflowing value, recorded for the
    // narrowing cutoff (`Rebind` lowers to nothing — provenance only).
    for (name, scope, at, ix) in std::mem::take(&mut f.flow_rebinds) {
        let event = &ad.events()[ix];
        let token = event.span();
        let expr = expr_on(ad, &mut st.minted, out, event);
        out.place_writes.push(crate::build::query_extract::PlaceWrite { token, lands: at, expr });
        let edge = crate::model::file_analysis::FlowEdge {
            reassigns: reassigns(&st.minted, ix),
            target_name: name,
            target_scope: scope,
            target_at: at,
            target_token: Some(token),
            source: Span { start: at, end: at },
            extraction: crate::model::file_analysis::Extraction::Rebind,
        };
        edges.push((edge, None));
    }
    edges.extend(std::mem::take(&mut f.claims).into_iter().map(|edge| (edge, None)));
    for Claimed { says, of, at } in std::mem::take(&mut f.claimed) {
        let of = WitnessAttachment::Expr(of);
        let says = says.value(out, st.pack, at.start);
        let payload = match crate::model::witnesses::BoundType::declared(says) {
            Some(says) => WitnessPayload::Composite(Box::new(crate::model::witnesses::Composite::Claimed { says, of: Some(of) })),
            None => WitnessPayload::Edge(of),
        };
        out.witnesses.push(skeleton_witness(WitnessAttachment::Expr(at), "claimed", payload, at));
    }
    // Lower the value-flow edges to type-tier witnesses (the bag is canonical
    // for types; the edges are the provenance tier above it).
    // A constant holds its value wherever it is read, a read written above
    // its declaration included.
    let file_span = out.scopes.first().map(|s| s.span);
    for (fe, declares) in edges {
        if let Some(mut w) = fe.lower_to_witness() {
            match declares {
                Some((scope, token, name, att, constant)) => {
                    w.attachment = att;
                    if let Some(file) = file_span.filter(|_| constant) {
                        w.span = file;
                    }
                    out.decl_facts.push((scope, token, name, w));
                }
                None => out.witnesses.push(w),
            }
        }
        out.flow_edges.push(fe);
    }
}

/// What a written part goes through: a variable's read, or a member of the
/// object a receiver holds.
enum PartRoot {
    Var(usize),
    Member(Span, String),
}

/// The variable or member a write to a part of a value goes through, and the
/// hops from it down to the part, outermost first: `$a['x'][] = v` is `$a`
/// with `x` then an append. A part no subscript names (a call's result, a
/// literal) is none.
fn part_path(ad: &Adorned, minted: &[Minted], at: &Event) -> Option<(PartRoot, Vec<WriteKey>)> {
    let mut hops = Vec::new();
    let mut at = at;
    while let Some((hop, base)) = ad.on(at).filter(|d| d.cap == Capture::Expr(ExprCap::Drill)).find_map(|d| {
        let part = |cap: DrillCap| ad.in_match(d.match_id, Capture::Drill(cap));
        let hop = if let Some(k) = part(DrillCap::Key) {
            WriteKey::Hash(k.text.to_string())
        } else if let Some(i) = part(DrillCap::Index) {
            WriteKey::Index(i.text.trim().parse::<i32>().ok()?)
        } else if let Some(i) = part(DrillCap::Ordinal) {
            WriteKey::Index(i.text.trim().parse::<i32>().ok().filter(|&n| n >= 1)? - 1)
        } else if part(DrillCap::Computed).is_some() {
            WriteKey::AnyEntry
        } else if part(DrillCap::Append).is_some() {
            WriteKey::Append
        } else {
            return None;
        };
        Some((hop, part(DrillCap::Base)?))
    }) {
        hops.push(hop);
        at = base;
    }
    hops.reverse();
    let var = ad.on_ixs(at).find_map(|i| {
        let e = &ad.events()[i];
        (e.cap == Capture::Expr(ExprCap::ReadVar)).then_some(())?;
        minted[ad.in_match_ix(e.match_id, Capture::Expr(ExprCap::ReadVarName)).unwrap_or(i)].var_read
    });
    let root = match var {
        Some(row) => PartRoot::Var(row),
        None => {
            let read = ad.on_ixs(at).filter_map(|i| minted[i].projects.as_deref()).last()?;
            PartRoot::Member(read.receiver, read.member.clone())
        }
    };
    Some((root, hops))
}

/// The span whose witness is match `mid`'s inflowing value: its
/// `@flow.source` node. A wrapper (`(5)`) carries its content's value as an
/// edge (`@expr.wrapper`), and a value merely inside the source — an
/// argument, an operand — is not its value.
fn source_value_span(ad: &Adorned, mid: usize) -> Option<Span> {
    ad.in_match(mid, Capture::Flow(FlowCap::Source)).map(Event::span)
}

/// A bare identifier lexeme — the only shape that can name an enumerator.
/// Pure string test (no node-kind probe) so every language's capture text
/// routes through the same rule.
fn is_identifier_text(s: &str) -> bool {
    !s.is_empty()
        && !s.as_bytes()[0].is_ascii_digit()
        && s.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
}
