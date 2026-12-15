//! Where control paths rejoin, a place holds what it holds at the end of
//! every path that reaches the join (`docs/adr/cfg-tier.md`). This phase
//! mints those joins once, from the control document, the bound writes and
//! the tests that prove something of a place; the registry folds them at
//! query time.

use super::*;
use crate::model::file_analysis::{body_joins, BoundWrite, guard_region_witnesses, join_arms, Binding, BranchJoin, Construct, ControlKind, JoinPlan, Place, Proofs, Reach, Written};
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
        let assignments: Vec<(Node<'a>, String)> = self
            .syntax
            .file_nodes_of_kind(&[Kind::AssignmentExpression])
            .into_iter()
            .map(|n| n.ts())
            .flat_map(|n| {
                let left = n.field(Field::Left).filter(|l| !l.is(Kind::VariableDeclaration));
                // A list assignment rebinds each variable it lists
                // (`($c, $x) = f()`), as one assignment to each.
                let vars: Vec<String> = match left {
                    None => Vec::new(),
                    Some(left) => match self.get_var_text_from_lhs(left) {
                        Some(var) => vec![var],
                        None => self.lhs_list_targets(left).into_iter().flatten().map(|(var, _)| var).collect(),
                    },
                };
                vars.into_iter().map(move |var| (n, var))
            })
            .chain(parts.iter().cloned())
            .collect();
        let seeds = std::mem::take(&mut self.guard_seeds);
        let main = self.syntax.main().root().ts();
        let mut seen: HashSet<usize> = HashSet::new();
        let around: Vec<Node<'a>> = assignments
            .iter()
            .map(|&(n, _)| n)
            .chain(seeds.iter().map(|g| g.construct))
            .filter(|&n| self.syntax.root_of(n) == Some(main))
            .flat_map(|n| std::iter::once(n).chain(self.syntax.ancestors(n)))
            .filter(|n| seen.insert(n.id()))
            .collect();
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
            .iter()
            .filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method))
            .filter_map(|s| Some((s.id, self.callable_body(s.id, main)?)))
            .collect();
        crate::util::ghost_stats::count_by("effect.bodies", bodies.len() as u64);
        for &(_, body) in &bodies {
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
            view.returns = self.syntax.file_nodes_of_kind(&[Kind::ReturnExpression, Kind::GotoExpression]).into_iter().map(|n| node_to_span(n.ts())).collect();
        }
        let plan = JoinPlan::new(&view);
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
                Binding::Lexical(sym) => Some(BoundWrite { sym, at: fe.target_at, scope: fe.target_scope, reassigns: fe.reassigns, value: fe.stored_value(), part: false }),
                _ => None,
            })
            // A part write stores no whole value: past a later-running
            // body the variable may be what the write left.
            .chain(parts.iter().filter_map(|&(node, ref var)| {
                let at = crate::cst::assignment_write_point(node);
                let scope = self.scope_at_point(node.start_position());
                match self.binding_of(var, at, scope).0 {
                    Binding::Lexical(sym) => Some(BoundWrite { sym, at, scope, reassigns: false, value: None, part: true }),
                    _ => None,
                }
            }))
            .collect();
        // A call's write lands in the variable as a weak arm at the call
        // (`record_call_out_write`); a later pass of a loop around it, or of
        // a block run again (a callback), reads it from its start on.
        let call_writes = std::mem::take(&mut self.call_writes);
        // Its gate asks the call how it ends, so the call is named as a
        // gating statement's is.
        let named: HashSet<usize> = self.gate_calls.iter().map(|n| n.id()).collect();
        let unnamed: Vec<Node<'a>> = call_writes.iter().map(|&(call, ..)| call).filter(|c| !named.contains(&c.id())).collect();
        let mut seen_calls: HashSet<usize> = HashSet::new();
        self.gate_calls.extend(unnamed.into_iter().filter(|c| seen_calls.insert(c.id())));
        let mut copies: Vec<(Place, Span, Point, Point, WitnessPayload)> = Vec::new();
        for (call, var, place, arm) in &call_writes {
            let span = node_to_span(*call);
            let sid = self.scope_at_point(span.start);
            let (binding, home) = self.binding_of(var, span.end, sid);
            let reach = self.reach(sid, home);
            let born = match &binding {
                Binding::Lexical(sym) => Some(self.symbols[sym.0 as usize].span.start),
                _ => None,
            };
            let holding: Vec<&Construct> = plan
                .arms_holding(span.end)
                .filter(|(_, a)| contains(a.span, span))
                .take_while(|(_, a)| contains(reach.within, a.span))
                .filter(|(c, _)| contains(reach.within, c.span))
                .map(|(c, _)| c)
                .collect();
            let loops = holding
                .iter()
                .filter(|c| matches!(c.kind, ControlKind::Loop { .. }) && born.is_none_or(|b| !plan.binds_each_pass(c, b)))
                .map(|c| c.span.start);
            let upto = reach.chain.iter().copied().take_while(|&s| s != reach.stop);
            let blocks = upto
                .map(|level| self.scopes[level.0 as usize].span)
                .filter(|block| !holding.iter().any(|c| c.span == *block || c.arms.iter().any(|a| a.span == *block)))
                .map(|block| block.start);
            // Each pass after the first starts from the value the last one
            // left, the call's write in it: laid just past where the pass
            // starts, over what holds there (a head lands at the start).
            for start in loops.chain(blocks) {
                copies.push((place.clone(), Span { start, end: span.end }, start, Point { row: start.row, column: start.column + 1 }, arm.clone()));
            }
        }
        for (place, of, read, lands, arm) in copies {
            self.lay_weak_write(&place, of, read, lands, &arm);
        }
        // A call's write reaches past a later-running body as a part write
        // does.
        let writes: Vec<BoundWrite> = writes
            .into_iter()
            .chain(call_writes.iter().filter_map(|(call, var, _, _)| {
                let at = node_to_span(*call).end;
                let scope = self.scope_at_point(call.start_position());
                match self.binding_of(var, at, scope).0 {
                    Binding::Lexical(sym) => Some(BoundWrite { sym, at, scope, reassigns: false, value: None, part: true }),
                    _ => None,
                }
            }))
            .collect();
        let body_facts: Vec<Witness> =
            effect_arms.into_iter().chain(body_joins(&self.scopes, &self.symbols, &view.bodies, &self.refs, &writes)).collect();
        if assignments.is_empty() && seeds.is_empty() {
            for w in body_facts {
                self.push_witness(w);
            }
            return;
        }
        let untaken = std::mem::take(&mut self.untaken_proofs);
        let mut proofs: Proofs<'_> = HashMap::new();
        for p in &untaken {
            proofs.entry(p.of).or_default().push((&p.place, &p.payload));
        }
        let mut minted: HashSet<(Place, Span, JoinRole)> = HashSet::new();
        let mut witnesses: Vec<Witness> = Vec::new();
        let mut markers: Vec<(String, ScopeId, Point)> = Vec::new();

        let assignments: Vec<_> = assignments
            .into_iter()
            .map(|(node, var)| {
                let span = node_to_span(node);
                let at = crate::cst::assignment_write_point(node);
                let sid = self.scope_at_point(span.start);
                let (binding, home) = self.binding_of(&var, at, sid);
                (node, var, span, at, sid, binding, home)
            })
            .collect();
        // Where each variable is written: the points a try's body may
        // unwind from.
        let mut writes_of: HashMap<Binding, Vec<Written>> = HashMap::new();
        for (_, _, span, at, _, binding, _) in &assignments {
            writes_of.entry(binding.clone()).or_default().push(Written { at: *at, tokens: *span });
        }
        for (node, var, span, at, sid, binding, home) in assignments {
            let reach = self.reach(sid, home);
            let place = Place::variable(binding.clone());
            let writes = &writes_of[&binding];

            // Innermost first, inside the reach.
            // An arm ending where the write lands (`$x = $c ? 1 : 2`'s `2`)
            // is part of the value written, not around the write.
            let born = match &binding {
                Binding::Lexical(sym) => Some(self.symbols[sym.0 as usize].span.start),
                _ => None,
            };
            let holding: Vec<&Construct> = plan
                .arms_holding(at)
                .filter(|(_, a)| contains(a.span, span))
                .take_while(|(_, a)| contains(reach.within, a.span))
                .filter(|(c, _)| contains(reach.within, c.span))
                .filter(|(c, _)| born.is_none_or(|b| !plan.binds_each_pass(c, b)))
                .map(|(c, _)| c)
                .collect();
            for c in &holding {
                // An `elsif` (a branch that is wholly another's arm) joins
                // with the construct it is the arm of.
                if plan.is_lifted(c) {
                    continue;
                }
                let joins = match c.kind {
                    ControlKind::Branch => plan.branch_joins(c, None, self.scopes[sid.0 as usize].span, span, writes),
                    ControlKind::Loop { .. } => plan.loop_joins(c, None, writes),
                    ControlKind::Try { .. } => plan.try_joins(c, None, writes),
                    ControlKind::Block { .. } => continue,
                };
                // Held to the scope around the construct, so a sibling arm
                // never sees them.
                let scope = reach.joins_scope(&self.scopes, c.span, &joins);
                self.mint(&var, scope, &place, joins, &proofs, &mut minted, &mut witnesses);
            }

            // A block no construct runs conditionally (a bare block, `eval`,
            // a `map` callback) still bounds the write; past it the
            // variable is unknown, as no join says what the block left.
            let upto = |end: ScopeId| reach.chain.iter().copied().take_while(move |&s| s != end).zip(reach.chain.iter().copied().skip(1));
            for (level, parent) in upto(reach.stop) {
                let block = self.scopes[level.0 as usize].span;
                // A block a construct joins (its arm, or the construct when it
                // is the scope, as `for my $i` is) is already accounted for.
                if !holding.iter().any(|c| c.span == block || c.arms.iter().any(|a| a.span == block)) {
                    markers.push((var.clone(), parent, self.statement_end_holding(node, block)));
                }
            }

            // A write in a callable to a variable outside it reaches the
            // variable past the callable as a `MayBe` (`body_joins`).
        }

        // A test changes nothing a place holds, so its joins never replace
        // a value: each holds as a region past its construct, and where it
        // answers nothing the value coming in still stands. One is minted
        // only where it narrows: every path out of the construct carries a
        // proof about the place, and some path is gone.
        let narrowed = std::mem::take(&mut self.narrowed_arms);
        for seed in &seeds {
            for (place, key_vars) in &seed.places {
                let home = self.home_of(&place.root, seed.scope);
                let reach = self.reach(seed.scope, home);
                let bound_from = match &place.root {
                    Binding::Lexical(sym) => Some(self.symbols[sym.0 as usize].span.start),
                    _ => None,
                };
                let joins = plan.guard_joins(
                    node_to_span(seed.construct),
                    seed.asserts,
                    reach.within,
                    bound_from,
                    |of| proofs.get(&of).is_some_and(|ps| ps.iter().any(|(p, _)| *p == place)),
                    |arm| narrowed.iter().any(|(p, over)| p == place && contains(*over, arm)),
                );
                for after in joins {
                    if !minted.insert((place.clone(), after.of, after.role)) {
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
        for (variable, scope, at) in markers {
            self.push_reset_marker(variable, scope, at);
        }
    }

    /// The file's subs by name, for [`Self::local_callee`].
    fn local_callables(&self) -> HashMap<String, Vec<(SymbolId, Option<String>)>> {
        let mut out: HashMap<String, Vec<(SymbolId, Option<String>)>> = HashMap::new();
        for s in self.symbols.iter().filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method)) {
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
        if node.is(Kind::MethodCallExpression) {
            return true;
        }
        let name = match node.kind_of() {
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression
                if !self.is_bless_call(node) && self.indirect_method_call(node).is_none() =>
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
    fn callable_body(&self, sid: SymbolId, root: Node<'a>) -> Option<Node<'a>> {
        let scope = &self.scopes[self.owner_scope.get(&sid)?.0 as usize];
        let decl = root.descendant_for_point_range(scope.span.start, scope.span.end)?;
        decl.field(Field::Body).filter(|b| b.is(Kind::Block))
    }

    /// The joins of a variable, each landing as a write (`Reset` and its
    /// edge), held to `scope` so a sibling arm never sees it.
    #[allow(clippy::too_many_arguments)]
    fn mint(
        &self,
        var: &str,
        scope: ScopeId,
        place: &Place,
        joins: Vec<BranchJoin>,
        proofs: &Proofs<'_>,
        minted: &mut HashSet<(Place, Span, JoinRole)>,
        out: &mut Vec<Witness>,
    ) {
        for BranchJoin { role, of, lands, arms } in joins {
            if !minted.insert((place.clone(), of, role)) {
                continue;
            }
            let join = WitnessAttachment::Join { place: Box::new(place.clone()), of, role };
            for at in lands {
                out.push(self.join_point(var, scope, at, WitnessPayload::Reset));
                out.push(self.join_point(var, scope, at, WitnessPayload::Edge(join.clone())));
            }
            out.extend(join_arms(&join, place, &arms, proofs));
        }
    }

    /// The join a test makes, holding as a region from past its construct
    /// to the end of `scope`, cut where the place (or a key its subscripts
    /// read) is first written or disturbed.
    fn guard_region(&self, place: &Place, key_vars: &[String], scope: ScopeId, join: BranchJoin, proofs: &Proofs<'_>) -> Vec<Witness> {
        let end = self.scopes[scope.0 as usize].span.end;
        guard_region_witnesses(place, join, end, proofs, |region| {
            let disturbed = match place.is_variable() {
                true => self.rebinds.earliest_in(place, region),
                false => self.place_disturbances.as_ref().and_then(|idx| idx.earliest_in(place, region)),
            };
            let at = region.start;
            let rebound = key_vars.iter().map(|kv| {
                let var = Place::variable(self.binding_of(kv, at, scope).0);
                self.rebinds.earliest_in(&var, region)
            });
            crate::model::file_analysis::cut_region(region, std::iter::once(disturbed).chain(rebound))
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

    /// The scope a binding lives in, as `binding_of` answers it.
    fn home_of(&self, binding: &Binding, scope: ScopeId) -> ScopeId {
        match binding {
            Binding::Lexical(sym) | Binding::Receiver(sym) => self.symbols[sym.0 as usize].scope,
            Binding::Arguments(callable) => *callable,
            Binding::Package(..) => crate::model::file_analysis::outermost_scope(&self.scopes, scope),
        }
    }

    /// One witness on the variable at a join point, held to `scope` so a
    /// sibling arm never sees it.
    fn join_point(&self, var: &str, scope: ScopeId, at: Point, payload: WitnessPayload) -> Witness {
        Witness {
            attachment: WitnessAttachment::Variable { name: var.to_string(), scope },
            source: WitnessSource::Builder(JOIN_SOURCE.into()),
            payload,
            span: Span { start: at, end: at },
        }
    }

    /// The end of the statement that holds `block`, seen from `node` inside
    /// it: where the block rejoins its parent.
    fn statement_end_holding(&self, node: Node<'a>, block: Span) -> Point {
        self.syntax
            .ancestors(node)
            .find(|a| a.kind().ends_with("_statement") && a.start_position() <= block.start && a.end_position() >= block.end)
            .map_or(block.end, crate::cst::value_end)
    }
}

fn contains(outer: Span, inner: Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}
