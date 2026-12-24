//! Where control paths rejoin, a place holds what it holds at the end of
//! every path that reaches the join (`docs/adr/cfg-tier.md`). This phase
//! mints those joins once, from the control document, the bound writes and
//! the tests that prove something of a place; the registry folds them at
//! query time.

use super::control::ReturnsFrom;
use super::*;
use crate::model::file_analysis::{body_joins, BoundWrite, guard_region_witnesses, join_arms, Binding, BranchJoin, Construct, Holding, ControlKind, WriteScopes, JoinPlan, Landings, Minted, Place, Proofs, Reach, Stored, Writes, Written};
use crate::model::witnesses::{JoinRole, Witness, WitnessAttachment, WitnessPayload, WitnessSource, JOIN_SOURCE};
use std::collections::{HashMap, HashSet};

impl<'a> Builder<'a> {
    /// For every rebind, a join past each branch whose arm holds it, from
    /// the write out to the variable's binding (or the callable the write
    /// runs in); for every test that proves something of a place, where an
    /// arm of its construct leaves, a join past that construct and each
    /// branch around it. A construct is minted once per place, however many
    /// of its arms write.
    pub(super) fn assemble_joins(&mut self) {
        // A declaration binds fresh: there is no old value to join. A
        // rebind joins, and so does a write to a part of a variable: an
        // arm's value is the place at its end, its deltas laid over what
        // came in.
        let parts = std::mem::take(&mut self.part_writes);
        // What a `local` gives back lands where its block is left, not where
        // the source writes it.
        let given_back = std::mem::take(&mut self.given_back);
        // A call's write lands in the variable as a weak arm at the call
        // (`record_call_out_write`) and joins as any rebind does.
        let call_writes = std::mem::take(&mut self.call_writes);
        // A second name's write lands as a call's does, with no call to gate.
        let name_writes = std::mem::take(&mut self.name_writes);
        // Each with the binding it writes where the write names it itself
        // (a call handed `my $buf`, bound before its name is in scope).
        let assignments: Vec<(Node<'a>, String, Option<Binding>, bool, Option<Point>)> = self
            .variable_write_sites()
            .into_iter()
            .map(|(n, var)| (n, var, None, false, None))
            .chain(parts.iter().map(|(n, var)| (*n, var.clone(), None, false, None)))
            .chain(call_writes.iter().map(|(n, var, binding)| (*n, var.clone(), Some(binding.clone()), false, None)))
            .chain(self.alias_part_writes.iter().map(|(n, var, binding)| (*n, var.clone(), Some(binding.clone()), false, None)))
            .chain(name_writes.iter().map(|w| (w.site, w.var_text.clone(), Some(w.binding.clone()), w.opens, None)))
            .chain(given_back.iter().map(|(n, var, lands)| (*n, var.clone(), None, false, Some(*lands))))
            .collect();
        let seeds = std::mem::take(&mut self.guard_seeds);
        let main = self.syntax.main().root().ts();
        let mut seen: HashSet<usize> = HashSet::new();
        let around: Vec<Node<'a>> = assignments
            .iter()
            .map(|&(n, ..)| n)
            .chain(seeds.iter().map(|g| g.construct))
            .filter(|&n| self.syntax.root_of(n) == Some(main))
            .flat_map(|n| std::iter::once(n).chain(self.syntax.ancestors(n)))
            .filter(|n| seen.insert(n.id()))
            .collect();
        // A body that runs now: its scope is no callable's stop: what it writes is read on past
        // the call (`Scope::in_place`).
        let subs: HashSet<usize> = self.runs_now.iter().map(|rn| rn.sub.id()).collect();
        let in_place: Vec<ScopeId> = self.owner_scope.values().filter(|(_, decl)| subs.contains(&decl.id())).map(|(scope, _)| *scope).collect();
        for scope in in_place {
            self.scopes[scope.0 as usize].in_place = true;
        }
        let source = self.source;
        // A statement calling a sub comes back only if the sub does: one of
        // this file by its own body, every sub's body minting how it ends;
        // one elsewhere by what its file says (the effect lane, at query
        // time). A builtin's call states its own effect.
        let local = self.local_callables();
        let gate = |n: Node<'a>| self.statement_call(n).filter(|&c| self.gate_callee(&local, c));
        let mut walk = super::control::ViewWalk::default();
        let mut gates = walk.walk(around, source, &gate);
        let bodies: Vec<(SymbolId, Node<'a>)> = self
            .symbols
            .every()
            .filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method))
            .filter_map(|s| Some((s.id, self.callable_body(s.id)?)))
            .collect();
        crate::util::ghost_stats::count_by("effect.bodies", bodies.len() as u64);
        // A `sub {…}` its call runs before returning is no later-running
        // body: its statements run in place, as its contract says.
        let runs_now = self.runs_now.clone();
        for rn in &runs_now {
            gates.extend(walk.runs_now(rn.call, rn.sub, rn.runs, rn.catches, source, &gate));
        }
        let now: HashSet<usize> = runs_now.iter().filter_map(|rn| rn.sub.field(Field::Body)).map(|b| b.id()).collect();
        for &(_, body) in bodies.iter().filter(|(_, b)| !now.contains(&b.id())) {
            // A named sub exists before its text runs; an anonymous one
            // where its expression does.
            let hoisted = self.syntax.parent(body).is_some_and(|d| d.field(Field::Name).is_some());
            let made_before = self.syntax.parent(body).and_then(|made| self.syntax.parent(made)).and_then(|around| self.runs_before(around)).map(|s| s.start);
            walk.body(node_to_span(body), !body.has_error(), hoisted, made_before);
            gates.extend(walk.walk(super::control::statements_of(body), source, &gate));
        }
        let mut view = walk.finish();
        drop(local);
        self.gate_calls = gates;
        if !bodies.is_empty() {
            // A `goto` may land anywhere; a `return` comes back from its own
            // callable only, and one that runs in place is no body here.
            let returns = |n: Node<'a>| match super::control::returns_from(self.syntax, self.control_roles(), n) {
                Some(ReturnsFrom::Callable(sub)) => sub.field(Field::Body).is_none_or(|b| !now.contains(&b.id())),
                Some(ReturnsFrom::Block(_)) => false,
                None => true,
            };
            view.returns = self
                .syntax
                .file_nodes_of_kind(&[Kind::ReturnExpression, Kind::GotoExpression])
                .into_iter()
                .map(|n| n.ts())
                .filter(|&n| n.is(Kind::GotoExpression) || returns(n))
                .map(node_to_span)
                .collect();
        }
        let plan = JoinPlan::new(&view);
        // A loop that binds the topic for its passes (`for (@xs)`, `map`,
        // `sort`) localizes it: past the loop it holds what it held before.
        let mut localized: HashSet<(usize, Binding)> = HashSet::new();
        for (node, start, names) in &self.topic_rebinds {
            for name in names.iter() {
                localized.insert((node.id(), self.binding_key_in(name, *start, self.scope_at_point(*start))));
            }
        }
        let localizes = |c: &Construct, binding: &Binding| {
            self.syntax.covering(c.span.start, c.span.end).is_some_and(|n| localized.contains(&(n.ts().id(), binding.clone())))
        };
        // A body the parser could not read states nothing, the top.
        let effect_arms: Vec<Witness> = bodies
            .into_iter()
            .filter(|(_, body)| !body.has_error())
            .flat_map(|(sid, body)| plan.effect_arms(sid, node_to_span(body)))
            .collect();
        let writes: Vec<BoundWrite> = self
            .flow_edges
            .iter()
            .filter_map(|fe| match self.binding_of(&fe.target_name, fe.target_at, fe.target_scope).0 {
                Binding::Lexical(sym) => Some(BoundWrite { sym, at: fe.target_at, scope: fe.target_scope, target: None, reassigns: fe.reassigns, value: fe.stored_value(), part: false }),
                _ => None,
            })
            // A part write stores no whole value: past a later-running
            // body the variable may be what the write left.
            .chain(parts.iter().map(|(n, var)| (*n, var, crate::cst::assignment_write_point(*n))).chain(given_back.iter().map(|(n, var, lands)| (*n, var, *lands))).filter_map(|(node, var, at)| {
                let scope = self.scope_of(node);
                match self.binding_of(var, at, scope).0 {
                    Binding::Lexical(sym) => Some(BoundWrite { sym, at, scope, target: None, reassigns: false, value: None, part: true }),
                    _ => None,
                }
            }))
            .collect();
        // Its gate asks the call how it ends, so the call is named as a
        // gating statement's is.
        let named: HashSet<usize> = self.gate_calls.iter().map(|n| n.id()).collect();
        let unnamed: Vec<Node<'a>> = call_writes.iter().map(|(call, ..)| *call).filter(|c| !named.contains(&c.id())).collect();
        let mut seen_calls: HashSet<usize> = HashSet::new();
        self.gate_calls.extend(unnamed.into_iter().filter(|c| seen_calls.insert(c.id())));
        // A call's write reaches past a later-running body as a part write
        // does.
        let writes: Vec<BoundWrite> = writes
            .into_iter()
            .chain(call_writes.iter().map(|(n, _, b)| (*n, b)).chain(name_writes.iter().map(|w| (w.site, &w.binding))).filter_map(|(call, binding)| {
                let at = node_to_span(call).end;
                let scope = self.scope_of(call);
                match binding {
                    Binding::Lexical(sym) => Some(BoundWrite { sym: *sym, at, scope, target: None, reassigns: false, value: None, part: true }),
                    _ => None,
                }
            }))
            .collect();
        let body_facts: Vec<Witness> =
            effect_arms.into_iter().chain(body_joins(&self.scopes, &self.symbols, &view.bodies, self.refs.every(), &writes)).collect();
        if assignments.is_empty() && seeds.is_empty() {
            for w in body_facts {
                self.push_witness(w);
            }
            return;
        }
        let untaken = std::mem::take(&mut self.untaken_proofs);
        let mut proofs: Proofs<'_> = HashMap::new();
        for p in &untaken {
            let disturbed = |over: Span| self.place_disturbed(self.place_disturbances.as_ref(), &p.place, &p.key_vars, p.scope, p.of.end, over);
            if !crate::model::file_analysis::still_proved(&p.since, disturbed) {
                continue;
            }
            proofs.entry(p.of).or_default().push((&p.place, &p.payload));
        }
        let mut minted = Minted::default();
        let mut witnesses: Vec<Witness> = Vec::new();
        let mut landings = Landings::default();
        // Each loop's head join for each place it carries, for the
        // partitioned heads below.
        // In write order, so what they mint is in source order.
        let mut heads: Vec<(Span, Place, BranchJoin)> = Vec::new();

        let assignments: Vec<_> = assignments
            .into_iter()
            .map(|(node, var, written, opens, lands)| {
                let span = node_to_span(node);
                let at = lands.unwrap_or_else(|| crate::cst::assignment_write_point(node));
                let sid = self.scope_of(node);
                let (binding, home) = match written {
                    Some(b) => {
                        let home = self.home_of(&b, sid);
                        (b, home)
                    }
                    None => self.binding_of(&var, at, sid),
                };
                (node, span, at, sid, binding, home, opens)
            })
            .collect();
        // Where each variable is written: the points a try's body may
        // unwind from.
        let mut writes_of: HashMap<Binding, Vec<Written>> = HashMap::new();
        // What each variable is given: an escape opens what it holds and
        // leaves what it is, so no test of it sees one.
        let mut defined_by: HashMap<Binding, Vec<Written>> = HashMap::new();
        for (node, span, at, _, binding, _, opens) in &assignments {
            writes_of.entry(binding.clone()).or_default().push(Written { at: *at, tokens: *span, opens: *opens });
            if !self.escape_writes.contains(&node.id()) {
                defined_by.entry(binding.clone()).or_default().push(Written { at: *at, tokens: *span, opens: *opens });
            }
        }
        for (node, span, at, sid, binding, home, _) in assignments {
            let reach = self.reach(sid, home);
            let place = Place::variable(binding.clone());
            let writes = Writes { at: &writes_of[&binding], kindless: self.escape_writes.contains(&node.id()).then_some(span) };

            // Innermost first, inside the reach.
            // An arm ending where the write lands (`$x = $c ? 1 : 2`'s `2`)
            // is part of the value written, not around the write.
            let born = match &binding {
                Binding::Lexical(sym) => Some(self.symbols[sym.0 as usize].span.start),
                _ => None,
            };
            // An escape holds to the end of its scope (`mutation_extension`):
            // a branch inside that scope needs no join to carry it, and one
            // would carry out the kind a test gave the place in an arm, which
            // an escape never changes. A loop inside still joins: the escape
            // reaches the reads before it on the next pass round the back edge.
            let held = self.escape_writes.contains(&node.id()).then(|| self.scopes[self.scope_at_point(node.start_position()).0 as usize].span);
            let holding: Vec<_> = plan
                .arms_holding(at)
                .filter(|(_, a)| contains(a.span, span))
                .take_while(|(_, a)| contains(reach.within, a.span))
                .map(|(c, _)| (c, false))
                .chain(plan.deciding_tests(span).map(|c| (c, true)))
                .filter(|(c, _)| contains(reach.within, c.span))
                .filter(|(c, _)| born.is_none_or(|b| !plan.binds_each_pass(c, b)))
                .filter(|(c, _)| held.is_none_or(|h| matches!(c.kind, ControlKind::Loop { .. }) || !contains(h, c.span)))
                .collect();
            // The scope the write is held to, and the one around each
            // construct that carries it out.
            let held_in = WriteScopes {
                write: self.scopes[sid.0 as usize].span,
                carried: holding
                    .iter()
                    .filter(|(c, _)| !plan.is_lifted(c))
                    .map(|(c, _)| (c.span, self.scopes[self.holding_scope(&reach, c.span).0 as usize].span))
                    .collect(),
            };
            for Holding { construct: c, tested, past_unread } in plan.held(holding) {
                // An `elsif` (a branch that is wholly another's arm) joins
                // with the construct it is the arm of.
                if (plan.is_lifted(c) && !tested) || writes.opened_by(c) {
                    continue;
                }
                if tested && !minted.test(&place, c) {
                    continue;
                }
                let joins = match c.kind {
                    _ if tested => plan.tested_joins(c, None, writes, localizes(c, &binding), past_unread),
                    ControlKind::Branch => plan.branch_joins(c, None, &held_in, span, writes, past_unread),
                    ControlKind::Loop { .. } => plan.loop_joins(c, None, writes, localizes(c, &binding)),
                    ControlKind::Try { .. } => plan.try_joins(c, None, writes),
                    ControlKind::Block { .. } => plan.block_joins(c, None, writes),
                };
                if matches!(c.kind, ControlKind::Loop { .. }) {
                    if let Some(h) = joins.iter().find(|j| j.role == JoinRole::Head) {
                        if !heads.iter().any(|(of, p, _)| *of == c.span && *p == place) {
                            heads.push((c.span, place.clone(), h.clone()));
                        }
                    }
                }
                // Each join held to the scope around its own construct, so a
                // sibling arm never sees it: a branch closing one of `c`'s
                // arms lands inside that arm, and held to `c`'s scope its
                // landing would stand for the next arm's test.
                for join in joins {
                    let scope = reach.joins_scope(&self.scopes, join.of, std::slice::from_ref(&join));
                    if minted.join(&place, &join) {
                        landings.add(&place, &join, (scope != home).then(|| self.scopes[scope.0 as usize].span.end));
                        let att = WitnessAttachment::Join { place: Box::new(place.clone()), of: join.of, role: join.role };
                        witnesses.extend(join_arms(&att, &place, &join.arms, &proofs));
                    }
                }
            }

            // A write in a callable to a variable outside it reaches the
            // variable past the callable as a `MayBe` (`body_joins`).
        }

        let stored = self.flow_edges.iter().map(|fe| Stored {
            place: Place::variable(self.binding_of(&fe.target_name, fe.target_at, fe.target_scope).0),
            value: fe.source,
            at: fe.target_at,
        });
        witnesses.extend(landings.into_witnesses(stored));
        witnesses.extend(self.partitioned_heads(&plan, &heads, &defined_by, &proofs));

        // A test changes nothing a place holds, so its joins never replace
        // a value: each holds as a region past its construct, and where it
        // answers nothing the value coming in still stands. One is minted
        // only where it narrows: every path out of the construct carries a
        // proof about the place, and some path is gone.
        let narrowed = std::mem::take(&mut self.narrowed_arms);
        for seed in &seeds {
            let Some(test) = plan.guard_test(node_to_span(seed.construct), seed.asserts) else { continue };
            for (place, key_vars) in &seed.places {
                let home = self.home_of(&place.root, seed.scope);
                let reach = self.reach(seed.scope, home);
                let bound_from = match &place.root {
                    Binding::Lexical(sym) => Some(self.symbols[sym.0 as usize].span.start),
                    _ => None,
                };
                let joins = test.joins(
                    reach.within,
                    bound_from,
                    |of| proofs.get(&of).is_some_and(|ps| ps.iter().any(|(p, _)| *p == place)),
                    |arm| narrowed.iter().any(|(p, over)| p == place && contains(*over, arm)),
                );
                for after in joins {
                    if !minted.join(&place, &after) {
                        continue;
                    }
                    let scope = self.holding_scope(&reach, after.of);
                    witnesses.extend(self.guard_region(place, key_vars, scope, after, &proofs));
                }
            }
        }

        for w in witnesses.into_iter().chain(body_facts) {
            self.push_witness(w);
        }
    }

    /// Trace partitioning on a loop-carried key's definedness (formalisms
    /// `Solver/Partition.lean`): where a guard proves a variable `$g` the
    /// loop carries defined, and neither `$g` nor another carried `$v` was
    /// written in the pass before the guard, `$v` there reads only its
    /// head's arms on which `$g` may be defined. A `$v` written inside the
    /// region reads the partitioned head and flows round the loop into its
    /// own arms: the two halves of its head would be one system, which the
    /// per-place head does not take, so such a region keeps the whole head.
    fn partitioned_heads(
        &mut self,
        plan: &JoinPlan<'_>,
        heads: &[(Span, Place, BranchJoin)],
        writes_of: &HashMap<Binding, Vec<Written>>,
        proofs: &Proofs<'_>,
    ) -> Vec<Witness> {
        let guards = std::mem::take(&mut self.partition_guards);
        let mut out = Vec::new();
        let written_in = |p: &Place, over: Span| {
            self.rebinds.earliest_in(p, over).is_some()
                || writes_of.get(&p.root).is_some_and(|ws| ws.iter().any(|w| w.at >= over.start && w.at < over.end))
        };
        for (g, region) in &guards {
            let Some(c) = plan
                .arms_holding(region.start)
                .map(|(c, _)| c)
                .find(|c| matches!(c.kind, ControlKind::Loop { .. }) && contains(c.span, *region))
            else {
                continue;
            };
            if !heads.iter().any(|(of, p, _)| *of == c.span && p == g) {
                continue;
            }
            // From the construct's start, not the head's land: a test or a
            // C-style step that writes the key runs before the body the
            // head lands at, and the key at the guard is then that write.
            let before = Span { start: c.span.start, end: region.start };
            if written_in(g, before) {
                crate::util::ghost_stats::count("partition.skip.key_written");
                continue;
            }
            for (_, v, vh) in heads.iter().filter(|(of, v, _)| *of == c.span && v != g) {
                if written_in(v, before) {
                    crate::util::ghost_stats::count("partition.skip.var_written");
                    continue;
                }
                if written_in(v, Span { start: region.start, end: Point { row: region.end.row, column: region.end.column + 1 } })
                    || writes_of.get(&v.root).is_some_and(|ws| ws.iter().any(|w| contains(*region, w.tokens)))
                {
                    crate::util::ghost_stats::count("partition.skip.var_written_inside");
                    continue;
                }
                let hd = WitnessAttachment::Join { place: Box::new(v.clone()), of: c.span, role: JoinRole::HeadDefined };
                let key = WitnessAttachment::Place(Box::new(g.clone()));
                for mut w in join_arms(&hd, v, &vh.arms, proofs) {
                    if matches!(w.payload, WitnessPayload::Edge(_)) {
                        let arm = std::mem::replace(&mut w.payload, WitnessPayload::Reset);
                        w.payload = WitnessPayload::KeyedArm { key: key.clone(), arm: Box::new(arm) };
                    }
                    out.push(w);
                }
                out.push(Witness {
                    attachment: WitnessAttachment::Place(Box::new(v.clone())),
                    source: WitnessSource::Builder(JOIN_SOURCE.into()),
                    payload: WitnessPayload::Edge(hd),
                    span: *region,
                });
                crate::util::ghost_stats::count("partition.minted");
            }
        }
        out
    }

    /// The file's subs by name, for [`Self::local_callee`].
    fn local_callables(&self) -> HashMap<String, Vec<(SymbolId, Option<String>)>> {
        let mut out: HashMap<String, Vec<(SymbolId, Option<String>)>> = HashMap::new();
        for s in self.symbols.every().filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method)) {
            out.entry(s.name.clone()).or_default().push((s.id, s.package.clone()));
        }
        out
    }

    /// The call a statement runs on its way through: the statement itself,
    /// or the value an assignment stores (`my $r = f();`, `$a = $b = f();`).
    /// Control reaches what follows only if that call comes back.
    pub(super) fn statement_call(&self, node: Node<'a>) -> Option<Node<'a>> {
        let mut node = crate::cst::peel_groups(node);
        while node.is(Kind::AssignmentExpression) {
            node = crate::cst::peel_groups(node.field(Field::Right)?);
        }
        Some(node)
    }

    /// Whether a call at `node` gates what follows it: a method call, a
    /// plain call to a sub of this file or elsewhere, or a builtin the
    /// language says does not come back (`die`, `exit`), whose call states
    /// how it ends on itself.
    fn gate_callee(&self, local: &HashMap<String, Vec<(SymbolId, Option<String>)>>, node: Node<'a>) -> bool {
        // An indirect-object site may be a method call, which gates like
        // one written with an arrow.
        if node.is(Kind::MethodCallExpression) || self.indirect_reading(node).is_some() {
            return true;
        }
        let name = match node.kind_of() {
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression
                if !self.is_bless_call(node) =>
            {
                self.forward_callee_name(node)
            }
            Kind::Func1opCallExpression | Kind::Func0opCallExpression | Kind::Function => self.builtin_call_name(node),
            _ => None,
        };
        let Some(name) = name else { return false };
        let (qualifier, bare) = crate::model::file_analysis::split_qualified(&name, &crate::model::conventions::PERL_SPELLINGS);
        let here = local
            .get(bare)
            .is_some_and(|subs| subs.iter().any(|(_, pkg)| super::visit_use::qualifier_admits_local_sub(qualifier, pkg.as_deref())));
        here
            || !crate::model::builtins::is_builtin(&name)
            || crate::model::builtins::builtin_ends(&name).is_some_and(|e| !e.completes())
    }

    /// The body block of the sub `sid` declares, where `root`'s tree holds it.
    fn callable_body(&self, sid: SymbolId) -> Option<Node<'a>> {
        let (_, decl) = self.owner_scope.get(&sid)?;
        decl.field(Field::Body).filter(|b| b.is(Kind::Block))
    }

    /// The join a test makes, holding as a region from past its construct
    /// to the end of `scope`, cut where the place (or a key its subscripts
    /// read) is first written or disturbed.
    fn guard_region(&self, place: &Place, key_vars: &[String], scope: ScopeId, join: BranchJoin, proofs: &Proofs<'_>) -> Vec<Witness> {
        let end = self.scopes[scope.0 as usize].span.end;
        guard_region_witnesses(place, join, end, proofs, |region| {
            let disturbed = self.place_disturbed(self.place_disturbances.as_ref(), place, key_vars, scope, region.start, region);
            crate::model::file_analysis::cut_region(region, [disturbed])
        })
    }

    /// The scopes from `sid` out, and where joins minted from there stop.
    fn reach(&self, sid: ScopeId, home: ScopeId) -> Reach {
        Reach::of(&self.scopes, sid, home)
    }

    /// The innermost scope of the reach holding `span`.
    fn holding_scope(&self, reach: &Reach, span: Span) -> ScopeId {
        reach.holding_scope(&self.scopes, span)
    }
}

fn contains(outer: Span, inner: Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

impl<'a> Builder<'a> {
    /// Every assignment and increment with each variable it rebinds: a list
    /// assignment rebinds each variable it lists (`($c, $x) = f()`).
    pub(super) fn variable_write_sites(&self) -> Vec<(Node<'a>, String)> {
        self.syntax
            .file_nodes_of_kind(&[Kind::AssignmentExpression, Kind::PostincExpression, Kind::PreincExpression])
            .into_iter()
            .map(|n| n.ts())
            .flat_map(|n| {
                // An increment rebinds the scalar it edits in place.
                let left = n
                    .field(Field::Left)
                    .or_else(|| crate::cst::scalar_edit_target(n))
                    .filter(|l| !l.is(Kind::VariableDeclaration));
                let vars: Vec<String> = match left {
                    None => Vec::new(),
                    Some(left) => match self.get_var_text_from_lhs(left) {
                        Some(var) => vec![var],
                        None => self.lhs_list_targets(left).into_iter().flatten().map(|(var, _)| var).collect(),
                    },
                };
                vars.into_iter().map(move |var| (n, var))
            })
            .collect()
    }
}
