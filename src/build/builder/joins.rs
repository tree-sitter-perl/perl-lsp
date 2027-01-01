//! Where control paths rejoin, a place holds what it holds at the end of
//! every path that reaches the join (`docs/adr/cfg-tier.md`). This phase
//! mints those joins once, from the control document, the bound writes and
//! the tests that prove something of a place; the registry folds them at
//! query time.

use super::control::ReturnsFrom;
use super::*;
use crate::model::file_analysis::{body_joins, kept_joins, Asked, BoundWrite, Leaves, Binding, BranchJoin, Construct, ControlKind, TestedPaths, JoinPlan, Laid, Mentions, Minted, Place, Proofs, Reach, Stored, Touches, WriteSite, WrittenAt, Writes, Written};
use crate::model::witnesses::{JoinRole, Witness, WitnessAttachment};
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
        // Whoever holds a reference to an array or hash (`f(\%h)`) may write
        // it at any time from then on: a part write to a later-running body.
        let handed_on = std::mem::take(&mut self.handed_on);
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
            .chain(parts.iter().map(|p| (p.node, p.var_text.clone(), None, false, None)))
            .chain(call_writes.iter().map(|(n, var, binding, _)| (*n, var.clone(), Some(binding.clone()), false, None)))
            .chain(self.alias_part_writes.iter().map(|(n, var, binding)| (*n, var.clone(), Some(binding.clone()), true, None)))
            .chain(name_writes.iter().map(|w| (w.site, w.var_text.clone(), Some(w.binding.clone()), w.closing, None)))
            .chain(given_back.iter().map(|(n, var, lands)| (*n, var.clone(), None, false, Some(*lands))))
            .collect();
        let seeds = std::mem::take(&mut self.guard_seeds);
        let main = self.syntax.main().root().ts();
        let mut seen: HashSet<usize> = HashSet::new();
        let around: Vec<Node<'a>> = assignments
            .iter()
            .map(|&(n, ..)| n)
            .chain(seeds.iter().map(|g| g.construct))
            // A jump by name reaches writes it is nowhere near.
            .chain(self.syntax.file_nodes_of_kind(&[Kind::GotoExpression, Kind::StatementLabel]).into_iter().map(|n| n.ts()))
            .filter(|&n| self.syntax.root_of(n) == Some(main))
            .flat_map(|n| {
                // A node seen has had what is around it seen.
                let fresh: Vec<Node<'a>> = std::iter::once(n).chain(self.syntax.ancestors(n)).take_while(|n| seen.insert(n.id())).collect();
                fresh
            })
            .collect();
        // A body that runs now: its scope is no callable's stop: what it writes is read on past
        // the call (`Scope::in_place`).
        let subs: HashSet<usize> = self.runs_now.iter().map(|rn| rn.sub.id()).collect();
        let in_place: Vec<ScopeId> = self.owner_scope.values().filter(|(_, decl)| subs.contains(&decl.id())).map(|(scope, _)| *scope).collect();
        for scope in in_place {
            self.scopes.edit(scope.0 as usize, |s| s.in_place = true);
        }
        let source = self.source;
        // A statement calling a sub comes back only if the sub does: one of
        // this file by its own body, every sub's body minting how it ends;
        // one elsewhere by what its file says (the effect lane, at query
        // time). A builtin's call states its own effect.
        let local = self.local_callables();
        let gate = |n: Node<'a>| self.statement_call(n).filter(|&c| self.gate_callee(&local, c));
        let mut walk = super::control::ViewWalk::new(self.syntax);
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
            walk.body(body, hoisted, made_before);
            gates.extend(walk.walk(super::control::statements_of(body), source, &gate));
        }
        let conds = walk.conds();
        let mut view = walk.finish();
        drop(local);
        let tested = self.tested_conds(conds);
        view.tested = TestedPaths::of(&view.constructs, tested);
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
        let writes: Vec<BoundWrite<'_>> = self
            .flow_edges
            .iter()
            .filter_map(|fe| match self.binding_of(&fe.target_name, fe.target_at, fe.target_scope).0 {
                Binding::Lexical(sym) => Some(BoundWrite { sym, at: fe.target_at, scope: fe.target_scope, target: None, reassigns: fe.reassigns, leaves: Leaves::stored(fe.stored_value()), part: false }),
                _ => None,
            })
            // A part write stores no whole value: past a later-running
            // body the variable may be what the write left.
            .chain(parts.iter().map(|p| (p.node, &p.var_text, crate::cst::assignment_write_point(self.syntax, p.node))).chain(given_back.iter().map(|(n, var, lands)| (*n, var, *lands))).chain(handed_on.iter().map(|(n, var)| (*n, var, node_to_span(*n).end))).filter_map(|(node, var, at)| {
                let scope = self.scope_of(node);
                match self.binding_of(var, at, scope).0 {
                    Binding::Lexical(sym) => Some(BoundWrite { sym, at, scope, target: None, reassigns: false, leaves: Leaves::AsItStands, part: true }),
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
        // A call's write, or a second name's, leaves the variable what it
        // held or what the site wrote; one to a part of it, what it held,
        // grown.
        let whole = call_writes.iter().map(|(n, _, b, written)| (*n, b, written)).chain(name_writes.iter().map(|w| (w.site, &w.binding, &w.written)));
        let whole = whole.map(|(n, b, written)| (n, b, Leaves::HeldOr(written), false));
        let writes: Vec<BoundWrite<'_>> = writes
            .into_iter()
            .chain(whole.chain(self.alias_part_writes.iter().map(|(n, _, b)| (*n, b, Leaves::AsItStands, true))).filter_map(|(site, binding, leaves, part)| {
                let at = node_to_span(site).end;
                let scope = self.scope_of(site);
                match binding {
                    Binding::Lexical(sym) => Some(BoundWrite { sym: *sym, at, scope, target: None, reassigns: !part, leaves, part }),
                    _ => None,
                }
            }))
            .collect();
        // An escape hands on what the variable holds, which the next run
        // finds as this one left it. The variable itself is handed on by a
        // reference to it, whose writes are laid on it (`name_writes`).
        let handed = self.key_writes.iter().filter(|w| w.escapes()).filter_map(|w| match self.binding_of(&w.var_text, w.span.start, w.scope).0 {
            Binding::Lexical(sym) => Some(BoundWrite { sym, at: w.span.start, scope: w.scope, target: None, reassigns: false, leaves: Leaves::AsItStands, part: true }),
            _ => None,
        });
        let kept: Vec<BoundWrite<'_>> = writes.iter().copied().chain(handed).collect();
        let body_facts: Vec<Witness> =
            effect_arms.into_iter().chain(body_joins(&self.scopes, &self.symbols, &view.bodies, self.refs.every(), &writes)).chain(kept_joins(&self.scopes, &self.symbols, &view, &kept, &HashSet::new())).collect();
        if assignments.is_empty() && seeds.is_empty() {
            for w in body_facts {
                self.push_witness(w);
            }
            return;
        }
        let untaken = std::mem::take(&mut self.untaken_proofs);
        let mut proofs = Proofs::default();
        for p in &untaken {
            let of_undef = p.payload.holds_of_undef();
            let disturbed = |over: Span| {
                let disturbed = self.place_disturbed(self.place_disturbances.as_ref(), &p.place, &p.key_vars, p.scope, p.of.end, over);
                disturbed.into_iter().chain(self.part_filled(&p.place, of_undef, over)).min()
            };
            if !crate::model::file_analysis::still_proved(&p.since, disturbed) || p.held.as_ref().is_some_and(|h| !self.held_stands(h, &p.place)) {
                continue;
            }
            proofs.prove(p.of, &p.place, &p.payload);
        }
        let mut minted = Minted::default();
        let mut laid = Laid::new(&plan, &proofs);
        // Each loop's head join for each place it carries, for the
        // partitioned heads below.
        // In write order, so what they mint is in source order.
        let mut heads: Vec<(Span, Place, BranchJoin)> = Vec::new();

        let assignments: Vec<_> = assignments
            .into_iter()
            .map(|(node, var, written, closing, lands)| {
                let span = node_to_span(node);
                let at = lands.unwrap_or_else(|| crate::cst::assignment_write_point(self.syntax, node));
                let sid = self.scope_of(node);
                let (binding, home) = match written {
                    Some(b) => {
                        let home = self.home_of(&b, sid);
                        (b, home)
                    }
                    None => self.binding_of(&var, at, sid),
                };
                (node, span, at, sid, binding, home, closing)
            })
            .collect();
        // Where each variable is written: the points a try's body may
        // unwind from.
        let mut written: HashMap<Binding, Vec<Written>> = HashMap::new();
        // What each variable is given: an escape opens what it holds and
        // leaves what it is, so no test of it sees one.
        let mut defined: HashMap<Binding, Vec<Written>> = HashMap::new();
        for (node, span, at, _, binding, _, closing) in &assignments {
            let write = Written { at: *at, tokens: *span, closing: *closing, escapes: self.escape_writes.contains(&node.id()) };
            written.entry(binding.clone()).or_default().push(write);
            if !write.escapes {
                defined.entry(binding.clone()).or_default().push(write);
            }
        }
        let mentions = Mentions::new(self.refs.every(), self.bag.all().iter().chain(&body_facts), std::mem::take(&mut self.keyed_reads));
        let proved = plan.proved_at(&proofs);
        let touches: HashMap<Binding, Touches<'_>> = written
            .iter()
            .map(|(binding, writes)| {
                let place = Place::variable(binding.clone());
                let root = binding.lexical().map(|sym| &self.symbols[sym.0 as usize]);
                let own = writes.iter().flat_map(|w| [w.at, w.tokens.start, w.tokens.end]).chain(root.map(|s| s.span.start));
                let own = own.chain(proved.get(&place).into_iter().flatten().copied());
                (binding.clone(), mentions.of(&place, root.map(|s| s.name.as_str()), own))
            })
            .collect();
        let sites = |by: HashMap<Binding, Vec<Written>>| -> HashMap<Binding, WrittenAt> { by.into_iter().map(|(b, ws)| (b, ws.into())).collect() };
        let (writes_of, defined_by) = (sites(written), sites(defined));
        for (node, span, at, sid, binding, home, _) in assignments {
            let place = Place::variable(binding.clone());
            let escapes = self.escape_writes.contains(&node.id());
            let born = match &binding {
                Binding::Lexical(sym) => Some(self.symbols[sym.0 as usize].span.start),
                _ => None,
            };
            let site = WriteSite {
                place: &place,
                at,
                scope: sid,
                home,
                bound_from: None,
                born,
                written: span,
                writes: Writes { at: &writes_of[&binding], kindless: escapes.then_some(span), touches: touches.get(&binding) },
                held: escapes.then(|| self.scopes[self.scope_at_point(node.start_position()).0 as usize].span),
                localizes: &|c| localizes(c, &binding),
            };
            for (scope, join) in plan.write_joins(&self.scopes, &site, &mut minted) {
                laid.join(&place, &join, (scope != home).then(|| self.scopes[scope.0 as usize].span.end));
                if join.role == JoinRole::Head {
                    heads.push((join.of, place.clone(), join));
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
        laid.land(stored);
        self.partitioned_heads(&plan, &heads, &defined_by, &mut laid);

        // A test changes nothing a place holds, so its joins never replace
        // a value: each holds as a region past its construct, and where it
        // answers nothing the value coming in still stands. One is minted
        // only where it narrows: every path out of the construct carries a
        // proof about the place, and some path is gone.
        let narrowed = std::mem::take(&mut self.narrowed_arms);
        let mut asked_of: HashMap<&Place, Asked<'_>> = HashMap::new();
        for seed in &seeds {
            let Some(test) = plan.guard_test(node_to_span(seed.construct), seed.asserts) else { continue };
            for (place, key_vars) in &seed.places {
                let home = self.home_of(&place.root, seed.scope);
                let reach = self.reach(seed.scope, home);
                let bound_from = match &place.root {
                    Binding::Lexical(sym) => Some(self.symbols[sym.0 as usize].span.start),
                    _ => None,
                };
                let before = asked_of.entry(place).or_insert_with(|| {
                    let root = place.root.lexical().map(|sym| &self.symbols[sym.0 as usize]);
                    let own = narrowed.starts(place).chain(proved.get(place).into_iter().flatten().copied());
                    Asked::new(mentions.of(place, root.map(|s| s.name.as_str()), own.chain(root.map(|s| s.span.start))))
                });
                let joins = test.joins(
                    before,
                    reach.within,
                    bound_from,
                    |of| proofs.of(&of, place).is_some(),
                    |arm| narrowed.holds(place, arm),
                );
                for after in joins {
                    if !minted.join(&place, &after) {
                        continue;
                    }
                    let scope = self.holding_scope(&reach, after.of);
                    self.guard_region(place, key_vars, scope, after, &mut laid);
                }
            }
        }

        let laid = laid.into_witnesses(|place| {
            touches.get(&place.root).filter(|_| place.is_variable()).into_iter().chain(asked_of.get(place).map(|a| &a.touches)).collect()
        });
        for w in laid.into_iter().chain(body_facts).chain(plan.comes_out_witnesses()) {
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
        writes_of: &HashMap<Binding, WrittenAt>,
        laid: &mut Laid<'_, '_>,
    ) {
        let guards = std::mem::take(&mut self.partition_guards);
        let written_in = |p: &Place, over: Span| {
            self.rebinds.earliest_in(p, over).is_some()
                || writes_of.get(&p.root).is_some_and(|ws| ws.landing_in(over).first().is_some_and(|w| w.at < over.end))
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
                    || writes_of.get(&v.root).is_some_and(|ws| ws.made_in(*region))
                {
                    crate::util::ghost_stats::count("partition.skip.var_written_inside");
                    continue;
                }
                let hd = WitnessAttachment::Join { place: Box::new(v.clone()), of: c.span, role: JoinRole::HeadDefined };
                laid.keyed(hd, v, g, &plan.spelled_out(vh.arms.clone(), Writes::NONE), *region);
                crate::util::ghost_stats::count("partition.minted");
            }
        }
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
        (here && !self.runs_over_own_sub(&name, node))
            || !self.runs_builtin(&name, node)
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
    fn guard_region(&self, place: &Place, key_vars: &[String], scope: ScopeId, join: BranchJoin, laid: &mut Laid<'_, '_>) {
        let end = self.scopes[scope.0 as usize].span.end;
        laid.region(place, join, end, |region, of_undef| {
            let disturbed = self.place_disturbed(self.place_disturbances.as_ref(), place, key_vars, scope, region.start, region);
            disturbed.into_iter().chain(self.part_filled(place, of_undef, region)).min()
        });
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
    /// Every assignment, increment and `bless` with each variable it gives a
    /// new value: a list assignment rebinds each variable it lists (`($c, $x)
    /// = f()`).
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
            .chain(self.blesses_of_variables.iter().cloned())
            .collect()
    }
}
