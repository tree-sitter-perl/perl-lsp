//! Post-passes and the fold (`run_fold_passes`): arity unions, call
//! `Invoke`s, member mirrors, return provenance, bag query wrappers.

use super::*;

/// The package an `our` declaration is gated to: `our` is a package
/// global with a lexical alias, so a bare use reaches it only from that
/// package. `None` for `my` / `state` / `field`, which are pure lexicals.
pub(super) fn our_gate(sym: &Symbol) -> Option<&str> {
    match &sym.detail {
        SymbolDetail::Variable { decl_kind, .. } if decl_kind.is_package_global() => sym.package.as_deref(),
        _ => None,
    }
}

/// Whether a use in package `use_pkg` sees a declaration gated to `gate`.
/// A package-less script puts both the `our` decl and bare uses in the
/// default `main`, but has no package range, so an absent package reads
/// as `main`.
pub(super) fn our_gate_admits(gate: Option<&str>, use_pkg: Option<&str>) -> bool {
    match gate {
        Some(decl_pkg) => use_pkg.unwrap_or("main") == decl_pkg,
        None => true,
    }
}

impl<'a> Builder<'a> {
    // ---- Post-passes ----

    pub(super) fn resolve_variable_refs(&mut self) {
        // The declarations each scope holds (`Symbol::variable_decl`). An
        // `our` is gated: a package-global with a lexical alias, reached as
        // bare `$version` only inside its own package; `my` / `state` /
        // `field` are pure-lexical.
        let mut scope_symbols: std::collections::HashMap<
            ScopeId,
            Vec<(&str, crate::model::file_analysis::VariableDecl<'_, SymbolId>)>,
        > = std::collections::HashMap::new();
        for sym in &self.symbols {
            if let Some(d) = sym.variable_decl() {
                scope_symbols.entry(sym.scope).or_default().push((sym.name.as_str(), d));
            }
        }

        // A declared package global (`our`, `use vars`) is the global its
        // `(package, name)` names, wherever the use is spelled.
        let mut globals: std::collections::HashMap<(String, String), SymbolId> =
            std::collections::HashMap::new();
        for sym in &self.symbols {
            if matches!(sym.detail, SymbolDetail::Variable { decl_kind, .. } if decl_kind.is_package_global()) {
                let pkg = sym.package.clone().unwrap_or_else(|| "main".to_string());
                globals.entry((pkg, sym.name.clone())).or_insert(sym.id);
            }
        }

        // A global nothing declares is the one Perl creates on first
        // mention: one minted symbol per `(package, name)`,
        // anchored at its earliest use, minted once every use is read.
        let mut undeclared: Vec<(usize, (String, String))> = Vec::new();
        for idx in 0..self.refs.len() {
            if !matches!(self.refs[idx].kind, RefKind::Variable | RefKind::ContainerAccess) {
                continue;
            }
            let r = &self.refs[idx];
            let use_pkg = self.package_at_pos(r.span.start);
            let chain = crate::model::file_analysis::lookup_chain(&self.scopes, r.scope);
            let outcome = crate::model::file_analysis::variable_use(
                &r.target_name,
                r.span.start,
                chain,
                use_pkg,
                &crate::model::conventions::PERL_SPELLINGS,
                |scope| {
                    scope_symbols.get(&scope).into_iter().flatten().filter_map(|(name, d)| (*name == r.target_name).then_some(*d))
                },
            );
            match outcome {
                crate::model::file_analysis::VariableUse::Declared(id) => self.refs[idx].bind_symbol(id),
                crate::model::file_analysis::VariableUse::Global { package, name } => {
                    match globals.get(&(package.clone(), name.clone())) {
                        Some(&id) => self.refs[idx].bind_symbol(id),
                        None => undeclared.push((idx, (package, name))),
                    }
                }
                crate::model::file_analysis::VariableUse::GatedOur => {}
            }
        }

        // Only a bare spelling of an ordinary name makes the global this
        // file's own; one named only qualified, or a special variable, is a
        // `Mention`.
        let mut owned: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
        for (idx, key) in &undeclared {
            if self.refs[*idx].target_name == key.1 && !crate::model::conventions::is_special_variable(&key.1) {
                owned.insert(key.clone());
            }
        }
        for (idx, key) in undeclared {
            let span = self.refs[idx].span;
            let id = match globals.get(&key) {
                Some(&id) => {
                    let sym = &mut self.symbols[id.0 as usize];
                    if span.start < sym.span.start {
                        sym.span = span;
                        sym.selection_span = span;
                    }
                    id
                }
                None => {
                    let sigil = key.1.chars().next().unwrap_or('$');
                    let decl_kind = if owned.contains(&key) { DeclKind::Implicit } else { DeclKind::Mention };
                    // File scope: a global is visible wherever its package is.
                    let id = self.add_symbol_in_scope(
                        ScopeId(0),
                        key.1.clone(),
                        SymKind::Variable,
                        span,
                        span,
                        SymbolDetail::Variable { sigil, decl_kind, initializer: crate::model::file_analysis::Initializer::Opaque, keys_of: None },
                        Namespace::Language,
                        Some(key.0.clone()),
                    );
                    globals.insert(key, id);
                    id
                }
            };
            self.refs[idx].bind_symbol(id);
        }
    }

    /// The fold's passes, once each. Every pass publishes edges or reads
    /// the bag, and none feeds an earlier one, so the edge passes run first
    /// and the readers after them: arity unions, call `Invoke`s and the
    /// member mirrors.
    ///
    /// Each pass is clear-and-emit, so running it again over a settled
    /// bag lands the same witnesses (`build_with_plugins_extra_re_fold`).
    pub(super) fn run_fold_passes(&mut self) {
        use crate::util::ghost_stats::timed;
        timed("fold::arity", || self.emit_arity_return_witnesses());
        timed("fold::mc_edges", || self.emit_method_call_return_edges());
        timed("fold::writeback", || self.write_back_sub_return_types());
    }

    /// Post-walk: the stringy pair keys of every method call's arguments,
    /// each bound to its call (`RefBinding::CallArgKey`). Whose keys they
    /// are depends on the receiver, which another file may type, so the
    /// owner is read off the call at query time with the index in hand
    /// (`FileAnalysis::deferred_hash_key_owner`): the receiver type's own
    /// claim, a column of the class, or the callee's named input. A call
    /// whose arguments a framework reads is no callable taking names
    /// (`docs/adr/named-arguments.md`), so its keys are left to the plugin.
    pub(super) fn emit_method_call_arg_keys(&mut self, sites: &CallSites<'a>) {
        // Ref order, so the keys this emits keep the order of their calls' refs.
        let mut by_ref: Vec<&CallSite<'a>> = sites.all().iter().collect();
        by_ref.sort_unstable_by_key(|s| s.ref_idx);
        let pending: Vec<(RefIdx, Node<'a>)> = by_ref
            .into_iter()
            .filter(|site| matches!(self.refs[site.ref_idx].kind, RefKind::MethodCall { invocant_span: Some(_), .. }))
            .filter_map(|site| Some((RefIdx(site.ref_idx as u32), site.args?)))
            .filter(|(_, args)| !self.framework_read.contains(&args.id()))
            .collect();
        // A method call's receiver fills the first parameter (`$_[0]`).
        let member = Some(crate::model::conventions::PERL_SPELLINGS.receiver);
        for (call, args) in pending {
            self.emit_call_arg_key_accesses(args, Gate::Deferred(call), member, None);
        }
    }

    /// Emit a `HashKeyAccess` ref for each key read off a method call's
    /// value (`$obj->get_config->{host}`), bound to that call
    /// (`RefBinding::CallValueKey`). Whose keys they are — the `Sub` that
    /// returns them, or the class of the instance it returns — is read at
    /// query time, with the index in hand.
    pub(super) fn emit_chained_hash_key_refs(&mut self) {
        // The chained shape only: a plain `$var->{key}` is the walk's.
        let chained: Vec<Node<'a>> = self
            .syntax
            .file_nodes_of_kind(&[Kind::HashElementExpression])
            .into_iter()
            .map(|n| n.ts())
            .filter(|n| crate::cst::nth_element(*n, 0).is_some_and(|c| c.is(Kind::MethodCallExpression)))
            .collect();
        let mut pending: Vec<(Span, String, AccessKind, RefIdx, Option<Box<Span>>)> = Vec::new();
        for &node in &chained {
            let Some(container) = crate::cst::nth_element(node, 0) else { continue };
            // One call: a `$o->$m` folded to several names has no one value.
            let Some(&[call]) = self.call_refs.get(&container.id()).map(Vec::as_slice) else { continue };
            let Some(key_node) = node.field(Field::Key) else { continue };
            let Some((key_text, is_dynamic)) = self.extract_key_text(key_node) else { continue };
            if is_dynamic {
                continue;
            }
            pending.push((
                node_to_span(key_node),
                key_text,
                self.determine_access(node),
                RefIdx(call as u32),
                self.evaluated_before(key_node),
            ));
        }
        // A function call's value (`pick(1)->{job}`): the walk minted the
        // key's ref, since a call the walk cannot bind (a builtin's) still
        // reads a key; one that is a single call's is bound to it here.
        let called: Vec<(usize, usize)> = self
            .syntax
            .file_nodes_of_kind(&[Kind::HashElementExpression])
            .into_iter()
            .map(|n| n.ts())
            .filter_map(|n| {
                let container = crate::cst::nth_element(n, 0)
                    .filter(|c| matches!(c.kind_of(), Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression))?;
                let &[call] = self.call_refs.get(&container.id())?.as_slice() else { return None };
                Some((*self.element_key_refs.get(&n.id())?, call))
            })
            .collect();
        for (key, call) in called {
            if self.refs[key].binding.is_none() && matches!(self.refs[call].kind, RefKind::FunctionCall) {
                self.refs[key].binding = Some(crate::model::file_analysis::RefBinding::CallValueKey { call: RefIdx(call as u32) });
            }
        }
        for (span, key_text, access, call, evaluated_before) in pending {
            self.refs.push(Ref {
                kind: RefKind::HashKeyAccess {
                    var_text: String::new(),
                    dies_on_undef: false,
                    literal: false,
                },
                span,
                scope: self.scope_at_point(span.start),
                target_name: key_text,
                access,
                binding: Some(crate::model::file_analysis::RefBinding::CallValueKey { call }),
                folded_from: None,
                arg_count: None,
                evaluated_before,
            });
        }
    }


    /// A key read off another element's value (`$n->{next}{job}`) is bound
    /// to that element's key (`RefBinding::ElementValueKey`): whose keys the
    /// stored value carries is read at query time, with the index in hand.
    pub(super) fn bind_element_value_keys(&mut self) {
        for (key, held) in std::mem::take(&mut self.element_value_keys) {
            let Some(&element) = self.element_key_refs.get(&held) else { continue };
            if self.refs[key].binding.is_none() {
                self.refs[key].binding = Some(crate::model::file_analysis::RefBinding::ElementValueKey {
                    element: RefIdx(element as u32),
                });
            }
        }
    }

    /// Re-emittable: every `MethodCall` ref's value is published as
    /// `Expression(refidx) → Invoke{..}` — the method on the receiver's
    /// full type, at the call's own args.
    ///
    /// Clear-and-emit on tag `method_call_return`, so a repeat run stays
    /// idempotent.
    pub(super) fn emit_method_call_return_edges(&mut self) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};

        self.bag.remove_by_source_tag("method_call_return");

        let mut edges: Vec<Witness> = Vec::new();
        for (i, r) in self.refs.iter().enumerate() {
            if !matches!(r.kind, RefKind::MethodCall { .. }) {
                continue;
            }
            // Every reader of a call's value enters at its `Expr`, where brand
            // overlays sit. The walk links it for calls it visits as values; a
            // call it never did (a statement, a plugin-emitted ref) is linked
            // here.
            if self.bag.iter_attachment(&WitnessAttachment::Expr(r.span)).next().is_none() {
                edges.push(Witness {
                    attachment: WitnessAttachment::Expr(r.span),
                    source: WitnessSource::Builder("method_call_return".into()),
                    payload: WitnessPayload::Edge(WitnessAttachment::Expression(
                        crate::model::witnesses::RefIdx(i as u32),
                    )),
                    span: r.span,
                });
            }
            // Refs we've already handed a Parametric witness keep
            // their custom InferredType — publishing the receiver-
            // class's plain return-type edge would mask the
            // row-class arg via FrameworkAwareTypeFold's
            // class-axis short-circuit. See
            // `parametric_emitted_refs` doc on the Builder struct.
            if self.parametric_emitted_refs.contains(&i) {
                continue;
            }
            let Some(payload) = self.method_call_invoke(i) else { continue };
            edges.push(Witness {
                attachment: WitnessAttachment::Expression(crate::model::witnesses::RefIdx(i as u32)),
                source: WitnessSource::Builder("method_call_return".into()),
                payload,
                span: r.span,
            });
        }
        for w in edges {
            self.push_witness(w);
        }
    }

    /// A method call's `Invoke`, asking the member it finds `aspect`: the
    /// method looked up from the receiver's class (or the token's explicit
    /// start), with the receiver's full type substituted. A plugin-emitted
    /// ref has no walked invocant; its declared class is the lookup and
    /// receiver.
    fn method_call_invoke(&self, i: usize) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::conventions::MethodToken;
        use crate::model::witnesses::{Callee, Lookup, WitnessAttachment, WitnessPayload};
        let r = &self.refs[i];
        let token = MethodToken::parse(&r.target_name);
        let walked = self.method_call_args.get(&i);
        let lookup = match token {
            MethodToken::Super(_) => Lookup::Super { writer: self.package_at_pos(r.span.start)?.to_string() },
            MethodToken::Bare(_) if walked.is_some() => Lookup::Receiver,
            MethodToken::Bare(_) => Lookup::Named(self.method_call_invocant.get(&i)?.clone()),
            t => Lookup::Named(t.literal_package()?.to_string()),
        };
        let receiver = match (&r.kind, walked) {
            (RefKind::MethodCall { invocant_span: Some(sp), .. }, Some(_)) => Some(WitnessAttachment::Expr(*sp)),
            _ => None,
        };
        Some(WitnessPayload::Invoke {
            callee: Callee::Method {
                name: token.name().to_string(),
                lookup,
                constructs: crate::model::conventions::is_constructor_name(token.name()),
            },
            receiver,
            args: walked.cloned(),
            demand: self.method_call_demand.get(&i).copied(),
        })
    }

    /// Step 2: emit a `UnionOnArgs` `ReturnExpr` per arity-
    /// discriminated sub on `Symbol(sub_id)` and
    /// `Member{owner, name}`. The bag's `ReturnExprReducer`
    /// dispatches the call's `arity_hint` against the union's
    /// branches.
    ///
    /// Walk-time arity classification stays a `Some(_)` enum on
    /// `ReturnInfo`; per-arm types are read out by querying each
    /// body's `Expr(span)` against the current bag. Only fires for
    /// arity-DISCRIMINATED subs (≥ 1 `Zero`/`Exact(_)` arm) — plain
    /// subs leave the per-Symbol slot empty so SubReturnReducer's
    /// stored-return read is what answers.
    ///
    /// Idempotent across re-runs — clears every prior
    /// `arity_detection` witness from the bag before re-emitting.
    pub(super) fn emit_arity_return_witnesses(&mut self) {
        use crate::model::witnesses::{
            ArgGuard, ReturnExpr, Witness, WitnessAttachment, WitnessPayload, WitnessSource,
        };

        self.bag.remove_by_source_tag("arity_detection");

        // Group return arms by scope. Only scopes with at least one
        // Zero / Exact arm are arity-discriminated.
        let mut by_scope: std::collections::HashMap<
            ScopeId,
            Vec<(ArityBranch, Span, bool, bool)>,
        > = std::collections::HashMap::new();
        // A `Vec` + membership set rather than a bare `HashSet`: the emission
        // loop below walks this in order, and a `HashSet` would walk it in
        // hash order — different between two builds of the same file, which
        // makes the bag (and the cache blob minted from it) nondeterministic.
        // Document order, since `return_infos` is already in walk order.
        let mut discriminated: Vec<ScopeId> = Vec::new();
        let mut discriminated_seen: std::collections::HashSet<ScopeId> =
            std::collections::HashSet::new();
        // An arm that returns `undef` is that value, not an `Expr` read.
        let arm = |span: Span, undef: bool| match undef {
            true => ReturnExpr::Concrete(InferredType::Undef),
            false => ReturnExpr::Of(WitnessAttachment::Expr(span)),
        };
        for ri in &self.return_infos {
            let Some(branch) = ri.arity_branch else { continue };
            if matches!(
                branch,
                ArityBranch::Zero
                    | ArityBranch::Exact(_)
                    | ArityBranch::AtMost(_)
                    | ArityBranch::AtLeast(_)
            ) {
                if discriminated_seen.insert(ri.scope) {
                    discriminated.push(ri.scope);
                }
            }
            if let Some(span) = ri.body_span {
                by_scope.entry(ri.scope).or_default().push((branch, span, ri.undef, ri.may_pass));
            }
        }

        let mut to_push: Vec<Witness> = Vec::new();
        // Symbols whose arity union governs: their non-arity `return_arm_chain`
        // fallback is retracted, so an arity the union doesn't guard answers
        // what the arms agree on rather than the arm-join's arity-blind merge
        // (which subsumes `HashRef` under a fluent `$self` return — the leak
        // that made Mojo::DOM::attr report the invocant class at arity 1).
        let mut authoritative_syms: Vec<SymbolId> = Vec::new();
        for scope in &discriminated {
            let Some(arms) = by_scope.get(scope) else { continue };
            // A band every lower arity of which a point arm takes first
            // (`return X unless @_; return Y` leaves `AtLeast(1)` below the
            // exit) is what the point arms leave: the fall-through.
            let points: std::collections::HashSet<u32> = arms
                .iter()
                .filter_map(|(b, ..)| match b {
                    ArityBranch::Zero => Some(0),
                    ArityBranch::Exact(n) => Some(*n),
                    _ => None,
                })
                .collect();
            let arms: Vec<(ArityBranch, Span, bool, bool)> = arms
                .iter()
                .map(|&(b, s, u, p)| match b {
                    ArityBranch::AtLeast(k) if (0..k).all(|i| points.contains(&i)) => (ArityBranch::Default, s, u, p),
                    b => (b, s, u, p),
                })
                .collect();
            let arms = &arms;
            // Narrow guards sort before broad ones: UnionOnArgs takes the
            // first guard that admits the arity and joins the arms under it.
            // Empty / Exact(N) before Default; ties keep source order.
            let mut sorted: Vec<(ArgGuard, ReturnExpr)> = Vec::new();
            // Guarded arms hold their arity even when their body doesn't type
            // yet: the read is lazy (the call's receiver, the index), and an
            // arm that never answers must leave its arity honestly empty
            // rather than ceding it to the fluent fall-through.
            // Pass 1a: exact-match guards (Empty / Exact) — most specific,
            // must precede the magnitude bands so a point arity claims its own
            // arm first (`unless @_` before `unless @_ > 1` at arity 0).
            for &(branch, body_span, undef, _) in arms {
                match branch {
                    ArityBranch::Zero => {
                        sorted.push((ArgGuard::Empty, arm(body_span, undef)));
                    }
                    ArityBranch::Exact(n) => {
                        sorted.push((ArgGuard::Exact(n), arm(body_span, undef)));
                    }
                    _ => {}
                }
            }
            // Pass 1b: magnitude bands (AtMost / AtLeast) — narrower than the
            // fluent Any arm, broader than an exact point.
            for &(branch, body_span, undef, _) in arms {
                match branch {
                    ArityBranch::AtMost(n) => {
                        sorted.push((ArgGuard::AtMost(n), arm(body_span, undef)));
                    }
                    ArityBranch::AtLeast(n) => {
                        sorted.push((ArgGuard::AtLeast(n), arm(body_span, undef)));
                    }
                    _ => {}
                }
            }
            // Pass 2: Default arm(s). Fold to a single fall-through branch
            // — multiple Default arms with disagreeing types lose
            // their disagreement signal here; the per-arm fold
            // (`SymbolReturnArmFold`) is what surfaces ambiguity.
            //
            // The fall-through fires only when NO earlier `unless`-guarded
            // arm returned. When an `AtMost(N)` early-return arm precedes it
            // (the Mojo `attr` getter guard), the fall-through can't fire at
            // arity ≤ N — so its guard is `AtLeast(N+1)`, not `Any`. This is
            // what keeps the fluent `return $self` from wrongly claiming the
            // low-arity getter slot: if the `AtMost` arm's own type didn't
            // resolve (dynamic key), that arity honestly answers None rather
            // than the fluent class. Without an AtMost peel, `Any` stands.
            let atmost_ceiling = arms
                .iter()
                .filter_map(|(b, ..)| match b {
                    ArityBranch::AtMost(n) => Some(*n),
                    _ => None,
                })
                .max();
            let default_arm: Option<(Span, bool)> = arms
                .iter()
                .filter(|(branch, ..)| matches!(branch, ArityBranch::Default))
                .map(|&(_, body_span, undef, _)| (body_span, undef))
                .last();
            if let Some((body_span, undef)) = default_arm {
                let guard = match atmost_ceiling {
                    Some(n) => ArgGuard::AtLeast(n.saturating_add(1)),
                    None => ArgGuard::Any,
                };
                sorted.push((guard, arm(body_span, undef)));
            }
            if sorted.is_empty() {
                continue;
            }
            let Some(sym_id) = self.find_sub_symbol_for_scope(*scope) else { continue };
            // The union governs every arity: an arity no arm guards reads the
            // arm join through `Unguarded`, which answers only when the
            // guarded arms agree. So the arity-blind arm join beside it is
            // retracted.
            sorted.push((ArgGuard::Unguarded, ReturnExpr::Of(WitnessAttachment::SymbolReturnArm(sym_id))));
            // A band whose return another test may skip falls through past
            // it: what the sub returns later joins under the same guard.
            // After `Unguarded`, which never admits an arity, so it joins
            // its band without voting on whether the guarded arms agree.
            let mut passed: Vec<ArgGuard> = Vec::new();
            for &(branch, .., may_pass) in arms {
                let guard = match branch {
                    ArityBranch::Zero => ArgGuard::Empty,
                    ArityBranch::Exact(n) => ArgGuard::Exact(n),
                    ArityBranch::AtMost(n) => ArgGuard::AtMost(n),
                    ArityBranch::AtLeast(n) => ArgGuard::AtLeast(n),
                    ArityBranch::Default => continue,
                };
                if may_pass && !passed.contains(&guard) {
                    passed.push(guard);
                }
            }
            for guard in passed {
                sorted.push((guard, ReturnExpr::Of(WitnessAttachment::SymbolReturnArm(sym_id))));
            }
            authoritative_syms.push(sym_id);
            let return_expr = ReturnExpr::UnionOnArgs { branches: sorted };
            // The Symbol attachment carries it for in-file Symbol-
            // keyed lookups. The Member attachment mirrors
            // for class-keyed dispatch (cross-file inheritance,
            // `\&Class::method` chase).
            let body_span = arms[0].1;
            to_push.push(Witness {
                attachment: WitnessAttachment::Symbol(sym_id),
                source: WitnessSource::Builder("arity_detection".into()),
                payload: WitnessPayload::ReturnExpr(return_expr.clone()),
                span: body_span,
            });
            if let Some(sym) = self.symbols.get(sym_id.0 as usize) {
                if let Some(class) = sym.package.clone() {
                    to_push.push(Witness {
                        attachment: WitnessAttachment::returns_of(class, sym.name.clone()),
                        source: WitnessSource::Builder("arity_detection".into()),
                        payload: WitnessPayload::ReturnExpr(return_expr),
                        span: body_span,
                    });
                }
            }
        }
        for sym_id in authoritative_syms {
            self.bag.remove_attachment_source(
                &WitnessAttachment::Symbol(sym_id),
                "return_arm_chain",
            );
        }
        for w in to_push {
            self.push_witness(w);
        }
    }

    /// Step 7: writeback. Mirror per-sym answers onto
    /// `Member{owner, name}` for the primary sym of each
    /// `(class, name)` pair, plus plugin-namespace bridges and
    /// inheritance edges. The primary mirror is published as
    /// `Edge(Symbol(sid))` — pure edge, no value duplication. The
    /// registry's materialization routes class-keyed queries through
    /// to the sym's own bag answer (UnionOnArgs, plugin override,
    /// arm fold, implicit-return edge), so any shape the sym carries
    /// surfaces uniformly. ReturnExpr declarations on
    /// `Member{owner, name}` (from
    /// `publish_class_accessor_union`) claim first and answer
    /// arity-aware queries; the writeback's Edge fills the
    /// no-arity-hint and Edge-fallback slots.
    ///
    /// Cross-file imports do not get a writeback push here — they
    /// resolve lazily via `query_sub_return_type` walking
    /// `module_index.find_exporters` and recursing into the cached
    /// module's `Symbol(cached_sid)`. Same registry, same rules; no
    /// local mirror needed.
    ///
    /// Plugin overrides surface through the registry
    /// (PluginOverrideReducer is registered first); their
    /// `PluginOverride` entry in `self.type_provenance` is what
    /// `--dump-package` shows.
    ///
    /// Idempotent across re-runs: `bag.remove_by_source_tag("local_return")`
    /// (and `"plugin_bridge"` / `"inheritance"`) at the start of every
    /// call drops the prior pass's witnesses before re-emitting.
    pub(super) fn write_back_sub_return_types(&mut self) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};

        self.bag.remove_by_source_tag("local_return");
        self.bag.remove_by_source_tag("plugin_bridge");
        self.bag.remove_by_source_tag("inheritance");

        // Publish `Member{owner, name} → Edge(Symbol(sid))`
        // for the primary sym of each (class, name) pair. The edge
        // routes class-keyed queries to the sym's own bag answer
        // (UnionOnArgs, plugin override, arm fold, implicit-return
        // edge — whichever the sym carries); the registry's
        // materialization handles every shape uniformly. No value
        // copying — the edge IS the mirror.
        //
        // Primary-dedup: the FIRST sym for `(class, name)` claims
        // the slot. Secondary syms (Mojo getter+writer sharing
        // `(class, name)`) participate via the cross-symbol
        // `ReturnExpr::UnionOnArgs` declaration pushed by
        // `publish_class_accessor_union` on the same attachment.
        // ReturnExprReducer runs first; the Edge below is a no-op
        // when UnionOnArgs answers and a useful fallback otherwise.
        // Walking every sym (not just ones with answers) is what
        // keeps the primary slot stable: a Mojo getter without a
        // default still occupies primary for `(class, name)` so
        // the writer's `ClassName(C)` doesn't surface as the
        // no-arity-hint default.
        let mut writeback_witnesses: Vec<Witness> = Vec::new();
        let mut method_on_class_seen: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();
        for sym in &self.symbols {
            if !matches!(sym.kind, SymKind::Sub | SymKind::Method) {
                continue;
            }
            let Some(class) = sym.package.clone() else { continue };
            let is_primary = method_on_class_seen.insert((class.clone(), sym.name.clone()));
            if is_primary {
                // How it ends rides the same mirror, minted only where the
                // symbol states something: a member defined here with no
                // effect answers the top without one.
                if self.bag.iter_attachment(&WitnessAttachment::SymbolEffects(sym.id)).next().is_some() {
                    writeback_witnesses.push(Witness {
                        attachment: WitnessAttachment::effects_of(class.clone(), sym.name.clone()),
                        source: WitnessSource::Builder("local_return".into()),
                        payload: WitnessPayload::Edge(WitnessAttachment::SymbolEffects(sym.id)),
                        span: sym.span,
                    });
                }
                writeback_witnesses.push(Witness {
                    attachment: WitnessAttachment::returns_of(class, sym.name.clone()),
                    source: WitnessSource::Builder("local_return".into()),
                    payload: WitnessPayload::Edge(WitnessAttachment::Symbol(sym.id)),
                    span: sym.span,
                });
            }
        }
        // Plugin-namespace bridges: each `PluginNamespace` declares
        // `bridges: [Class(C1), Class(C2), ...]` for entities that
        // should be reachable from those classes' method dispatch.
        // Emit `Member{C_i, entity.name} → Edge(Symbol(entity.id))`
        // edges so `find_method_return_type` resolves bridged
        // entities through the same bag path it uses for direct
        // class methods. Without these edges,
        // `find_method_return_type("Mojolicious", "admin", _, _)`
        // would miss helpers emitted on Mojolicious::Controller and
        // bridged into the Mojolicious lookup namespace.
        let zero = Span {
            start: Point { row: 0, column: 0 },
            end: Point { row: 0, column: 0 },
        };
        for ns in &self.plugin_namespaces {
            for b in &ns.bridges {
                let crate::model::file_analysis::Bridge::Class(class) = b;
                for sym_id in &ns.entities {
                    let Some(sym) = self.symbols.get(sym_id.0 as usize) else { continue };
                    if !matches!(sym.kind, SymKind::Sub | SymKind::Method) {
                        continue;
                    }
                    writeback_witnesses.push(Witness {
                        attachment: WitnessAttachment::returns_of(class.clone(), sym.name.clone()),
                        source: WitnessSource::Builder("plugin_bridge".into()),
                        payload: WitnessPayload::Edge(WitnessAttachment::Symbol(*sym_id)),
                        span: zero,
                    });
                }
            }
        }
        // Inheritance edges: for every (child, parent) entry in
        // `package_parents`, emit `Member(child, m) →
        // Edge(Member(parent, m))` for each method `m` known
        // on the parent (locally-declared or framework-synthesized).
        // The registry's edge-chase walks these the same way it
        // walks any other Edge — no procedural ancestor walker
        // needed in `query_rec`. Cross-file parents inherit via
        // the registry's existing cached-bag recursion in
        // `query_rec`'s `Member` arm: an edge into
        // `Member(P_cross, m)` re-enters `query` with the
        // same attachment shape, and the shared visited set closes
        // any mutual loops.
        //
        // Methods on the parent are enumerated locally — for parents
        // that are themselves cross-file the recursion delivers
        // their methods via the cached bag. Each local method-name
        // emission is enough: when child's `Member(C, m)`
        // bag has no local witness, the inheritance Edge points at
        // `Member(P, m)` and the registry follows it.
        // Sorted by child: `package_parents` is a `HashMap`, so iterating it
        // raw lands these witnesses in hash order — which differs between two
        // builds of the same file, making the bag (and the cache blob minted
        // from it) nondeterministic. Parent order within a child is `@ISA`
        // order and is left alone; that one IS semantic.
        let mut parents_snapshot: Vec<(String, Vec<String>)> = self
            .package_parents
            .iter()
            .map(|(c, ps)| (c.clone(), ps.clone()))
            .collect();
        parents_snapshot.sort_by(|a, b| a.0.cmp(&b.0));
        for (child, parents) in &parents_snapshot {
            // Per-child: track which methods already got an
            // inheritance edge, so the FIRST parent in `@ISA` order
            // wins (Perl's default DFS-MRO is left-to-right). Without
            // this dedup, two parents both defining `m` would push
            // two edges on `Member(child, m)` and the
            // materializer's latest-wins reducer would silently pick
            // the second-emitted parent.
            // Seeded with the child's OWN method names: an override must
            // never receive a parent edge, because Perl dispatch goes to the
            // local sub and the parent's answer would silently stand in for
            // it (a base's `sub file { undef }` typing an overriding
            // subclass's `file` as undef is the canonical miscarriage).
            let mut emitted_for_child: std::collections::HashSet<String> =
                crate::model::file_analysis::own_method_names(&self.symbols, child).collect();
            for parent in parents {
                if parent == child {
                    continue;
                }
                for sym in &self.symbols {
                    if sym.package.as_deref() != Some(parent.as_str()) {
                        continue;
                    }
                    if !matches!(sym.kind, SymKind::Sub | SymKind::Method) {
                        continue;
                    }
                    if !emitted_for_child.insert(sym.name.clone()) {
                        continue;
                    }
                    writeback_witnesses.push(Witness {
                        attachment: WitnessAttachment::returns_of(child.clone(), sym.name.clone()),
                        source: WitnessSource::Builder("inheritance".into()),
                        payload: WitnessPayload::Edge(WitnessAttachment::returns_of(parent.clone(), sym.name.clone())),
                        span: zero,
                    });
                }
            }
        }
        for w in writeback_witnesses {
            self.push_witness(w);
        }
    }

    /// Apply every `TypeOverride` in the registry to local Sub/Method
    /// symbols. Plugin-asserted return types win over inference; the
    /// override carries a `reason` that we record in
    /// `type_provenance` so a debugger can later answer "why does the
    /// LSP think `_route` returns `Mojolicious::Routes::Route`?"
    /// without re-running the build.
    ///
    /// Targets are matched on (name, package). Methods require an
    /// exact package match — overrides describe the home class, not
    /// the inheritance chain (a base class's override wins for that
    /// base's symbol; subclasses get it via the existing cross-file
    /// resolution path).
    ///
    /// Mechanism: pushes a Plugin-source `InferredType` witness onto
    /// `Symbol(sym_id)`. The `PluginOverrideReducer` priority
    /// short-circuit (witnesses.rs) makes that witness dominate any
    /// inferred Symbol+InferredType evidence — the override flows like
    /// the rest of the type-inference pipeline (no parallel "pinned by
    /// override" path).
    pub(super) fn apply_type_overrides(&mut self) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};

        // Snapshot first — can't borrow self.plugins while mutating
        // self.bag + self.type_provenance below.
        let pairs: Vec<(String, plugin::TypeOverride)> = self.plugins
            .overrides()
            .map(|(id, o)| (id.to_string(), o.clone()))
            .collect();
        self.install_demand_arms();
        if pairs.is_empty() {
            return;
        }
        let zero = Span {
            start: Point { row: 0, column: 0 },
            end: Point { row: 0, column: 0 },
        };
        for (plugin_id, ov) in pairs {
            // A `Method` override states a fact about a class, so it lives
            // where the class does: the file declaring it carries the
            // class-keyed fact, at the declaration, and every other file
            // reaches it through the cross-file `Member` walk. It covers a
            // method the class answers without declaring (generated,
            // `AUTOLOAD`); a declared one is answered by its symbol below.
            let payload = ov.return_type.as_ref().and_then(plugin::OverrideReturn::payload);
            let effect = ov.ends.as_deref().map(|e| {
                WitnessPayload::Effect(crate::model::witnesses::Effect::Ends(plugin::OverrideEnds::set(e)))
            });
            let home = match &ov.target {
                plugin::OverrideTarget::Method { class, name } => self
                    .namespace_ranges
                    .iter()
                    .find(|r| r.namespace == *class)
                    .map(|r| (class, name, Span { start: r.span.start, end: r.span.start })),
                plugin::OverrideTarget::Sub { .. } => None,
            };
            if let Some((class, name, at)) = home {
                if let Some(payload) = &payload {
                    self.push_witness(Witness {
                        attachment: WitnessAttachment::returns_of(class.clone(), name.clone()),
                        source: WitnessSource::Plugin(plugin_id.clone()),
                        payload: payload.clone(),
                        span: at,
                    });
                }
                if let Some(effect) = &effect {
                    self.push_witness(Witness {
                        attachment: WitnessAttachment::effects_of(class.clone(), name.clone()),
                        source: WitnessSource::Plugin(plugin_id.clone()),
                        payload: effect.clone(),
                        span: at,
                    });
                }
            }
            // Collect target SymbolIds in a snapshot so we can mutate
            // self.bag + self.type_provenance below without holding
            // an aliasing borrow on self.symbols.
            let mut targets: Vec<SymbolId> = Vec::new();
            for sym in &self.symbols {
                if !matches!(sym.kind, SymKind::Sub | SymKind::Method) { continue; }
                let target_matches = match &ov.target {
                    plugin::OverrideTarget::Method { class, name } => {
                        sym.name == *name && sym.package.as_deref() == Some(class.as_str())
                    }
                    plugin::OverrideTarget::Sub { package, name } => {
                        sym.name == *name && sym.package == *package
                    }
                };
                if !target_matches { continue; }
                if matches!(sym.detail, SymbolDetail::Sub { .. }) {
                    targets.push(sym.id);
                }
            }
            for sym_id in targets {
                // Zero-extent span — core-synthesized witness, no
                // user-visible "because: …" anchor needed beyond the
                // provenance entry below.
                if let Some(effect) = &effect {
                    self.push_witness(Witness {
                        attachment: WitnessAttachment::SymbolEffects(sym_id),
                        source: WitnessSource::Plugin(plugin_id.clone()),
                        payload: effect.clone(),
                        span: zero,
                    });
                }
                let Some(payload) = &payload else { continue };
                self.push_witness(Witness {
                    attachment: WitnessAttachment::Symbol(sym_id),
                    source: WitnessSource::Plugin(plugin_id.clone()),
                    payload: payload.clone(),
                    span: zero,
                });
                self.type_provenance.insert(
                    sym_id,
                    TypeProvenance::PluginOverride {
                        plugin_id: plugin_id.clone(),
                        reason: ov.reason.clone(),
                    },
                );
            }
        }
    }

    /// A plugin's demand arms, each where its class lives like any `Method`
    /// override's return, guarded by the demand it answers. A call reaches
    /// them through its receiver's class and its MRO, carrying its own
    /// demand (`docs/adr/return-expr.md` §Demand).
    fn install_demand_arms(&mut self) {
        use crate::build::plugin::Demand;
        use crate::model::witnesses::{
            CallDemand, DemandSet, DemandedArm, MemberAspect, ScalarReads, Witness, WitnessAttachment, WitnessPayload,
            WitnessSource,
        };
        let mut pending: Vec<Witness> = Vec::new();
        for arm in self.plugins.demand_arms() {
            let Some(home) = self.namespace_ranges.iter().find(|r| r.namespace == arm.class) else { continue };
            let payload = WitnessPayload::Demanded(Box::new(DemandedArm {
                runs: DemandSet::of(match arm.demand {
                    Demand::Scalar => CallDemand::Scalar,
                    Demand::List => CallDemand::List,
                }),
                reads: ScalarReads::Value,
                arm: WitnessPayload::ReturnExpr(arm.expr.clone()),
            }));
            let source = WitnessSource::Plugin(arm.plugin.clone());
            pending.push(Witness {
                attachment: WitnessAttachment::Member {
                    owner: arm.class.clone(),
                    space: crate::model::file_analysis::NamespaceId::CALLABLES,
                    name: arm.name.clone(),
                    aspect: MemberAspect::Returns,
                },
                source: source.clone(),
                payload: payload.clone(),
                span: Span { start: home.span.start, end: home.span.start },
            });
            // The declared callable states the same arms, as any `Method`
            // override's return lands on its symbol too: a question asked of
            // the symbol (the Surface's) reads the contract, not the body.
            for sym in self.symbols.iter().filter(|s| {
                matches!(s.kind, SymKind::Sub | SymKind::Method)
                    && matches!(s.detail, SymbolDetail::Sub { .. })
                    && s.name == arm.name
                    && s.package.as_deref() == Some(arm.class.as_str())
            }) {
                pending.push(Witness {
                    attachment: WitnessAttachment::Symbol(sym.id),
                    source: source.clone(),
                    payload: payload.clone(),
                    span: sym.span,
                });
            }
        }
        for w in pending {
            self.push_witness(w);
        }
    }

    /// A callable's collecting parameter (`my ($class, %args) = @_`, a
    /// signature's `%opts`) receives the named arguments its callers write,
    /// so its direct key reads are those arguments: each read is owned by the
    /// callable's named input, and the first read of a key declares it. Then
    /// the plain calls' argument keys, held back for this, are emitted.
    ///
    /// TODO(arg-key-flows-to-slot): a key read here and stored into the
    /// blessed slot (`bless { name => $args{name} }`) is one attr; joining
    /// the read to the slot follows the value, which is whole-program flow.
    /// Whether this file states what `owner`'s callable takes: it declares
    /// the callable, or a key of its input (a framework's constructor key,
    /// a `has`). Then the local table is authoritative for the call's keys.
    fn declares_input(&self, owner: &HashKeyOwner) -> bool {
        let HashKeyOwner::Input { package, name, .. } = owner else { return false };
        let ix = self.input_keys();
        let declares = ix.declares_keys_of(owner)
            || ix.callables_named(name).iter().any(|id| self.symbols[id.0 as usize].package.as_deref() == package.as_deref());
        // The index is the symbol table's own answer: the suite checks it
        // against the scan it stands for.
        #[cfg(test)]
        assert_eq!(
            declares,
            self.symbols.iter().any(|s| match (&s.kind, &s.detail) {
                (SymKind::Sub | SymKind::Method, _) => *s.name == **name && s.package.as_deref() == package.as_deref(),
                (SymKind::HashKeyDef, SymbolDetail::HashKeyDef { owner: o, .. }) => self.as_registered(o) == *owner,
                _ => false,
            }),
            "input index disagrees with the symbol table on {owner:?}",
        );
        declares
    }

    /// The keys a plugin says a method reads from the hash in a slot
    /// (`input_keys()`), minted with their docs in the file that declares
    /// the method, at its name. The owner is the method's input at that
    /// place, by the parameter mapping a call's keys take (`slot_at_place`),
    /// so `$minion->enqueue(t => [], { priority => 5 })` names them through
    /// its callee.
    ///
    /// A sub no source declares (Moo installs `has` from `import`) has its
    /// keys at the line of the package that installs it, as its named
    /// input: a call of the keyword binds to that module.
    pub(super) fn install_input_keys(&mut self) {
        use crate::build::plugin::OverrideTarget;
        let entries: Vec<crate::build::plugin::InputKeys> = self.plugins.input_keys().cloned().collect();
        for entry in entries {
            let (package, name, receiver) = match &entry.slot.target {
                OverrideTarget::Method { class, name } => {
                    (Some(class.as_str()), name.as_str(), Some(crate::model::conventions::PERL_SPELLINGS.receiver))
                }
                OverrideTarget::Sub { package, name } => (package.as_deref(), name.as_str(), None),
            };
            let declared = self.symbols.iter().find(|s| {
                matches!(s.kind, SymKind::Sub | SymKind::Method) && s.name == name && s.package.as_deref() == package
            });
            let (owner, at, scope, pkg) = match declared {
                Some(sub) => {
                    let SymbolDetail::Sub { params, .. } = &sub.detail else { continue };
                    // A place counted from the end, or any place, names no
                    // one parameter: its keys are the callee's names.
                    let slot = match entry.slot.place {
                        crate::model::file_analysis::SlotPlace::FromStart(place) => {
                            crate::model::file_analysis::slot_at_place(params, receiver, place)
                        }
                        _ => crate::model::file_analysis::InputSlot::Named,
                    };
                    let owner = HashKeyOwner::input_of(sub, &self.namespace_ranges).with_slot(slot);
                    (owner, sub.selection_span, sub.scope, sub.package.clone())
                }
                None => {
                    let (OverrideTarget::Sub { package: Some(module), .. }, crate::model::file_analysis::SlotPlace::NamesAfter(_)) =
                        (&entry.slot.target, entry.slot.place)
                    else {
                        continue;
                    };
                    let Some(line) = self.symbols.iter().find(|s| s.kind == SymKind::Package && *s.name == **module) else {
                        continue;
                    };
                    let owner = HashKeyOwner::named_input(Some(module.clone()), name);
                    (owner, line.selection_span, line.scope, Some(module.clone()))
                }
            };
            for key in entry.keys {
                if self.has_hash_key_def(&key.name, &owner) {
                    continue;
                }
                let detail = SymbolDetail::HashKeyDef { owner: owner.clone(), is_dynamic: false };
                let id = self.add_symbol_in_scope(scope, key.name, SymKind::HashKeyDef, at, at, detail, Namespace::Language, pkg.clone());
                self.symbols[id.0 as usize].presentation.doc = key.doc;
            }
        }
    }

    /// A sub that returns a lexical's value (`return $conf`, or `$conf` as
    /// its last statement) returns that lexical's keys: the lexical's group
    /// takes the `returned` role `Sub{pkg, sub}`, and each key's first site
    /// is its def — the mirror of `bind_collected_keys` for a parameter. A
    /// returned parameter keeps its input role too and mints no second def:
    /// its keys are declared once, as the input's.
    ///
    /// A sub whose every returned value is a hash literal, or a lexical only
    /// hash literals write, is marked `returns_own_keys`: the answer the key
    /// chase would walk its bag for (`FileAnalysis::returned_keys_owner`).
    pub(super) fn bind_returned_keys(&mut self) {
        use crate::model::witnesses::{Composite, WitnessAttachment, WitnessPayload};
        let mut returned: std::collections::HashMap<HashKeyOwner, HashKeyOwner> = std::collections::HashMap::new();
        let mut groups: Vec<(SymbolId, HashKeyOwner)> = Vec::new();
        // Per sub: whether every value arm seen so far is its own literal.
        let mut own: std::collections::HashMap<SymbolId, bool> = std::collections::HashMap::new();
        let is_literal = |bag: &crate::model::witnesses::WitnessBag, value: &WitnessAttachment| {
            bag.iter_attachment(value)
                .any(|w| matches!(&w.payload, WitnessPayload::Composite(c) if matches!(**c, Composite::Hash { .. })))
        };
        for w in self.bag.all() {
            let (WitnessAttachment::SymbolReturnArm(sub), WitnessPayload::Edge(arm @ WitnessAttachment::Expr(_))) =
                (&w.attachment, w.payload.written())
            else {
                continue;
            };
            if is_literal(&self.bag, arm) {
                own.entry(*sub).or_insert(true);
                continue;
            }
            // The arm is the value of a lexical: its place, whole.
            let place = self.bag.iter_attachment(arm).find_map(|v| match &v.payload {
                WitnessPayload::Edge(WitnessAttachment::Place(p)) if p.path.is_empty() => match p.root {
                    crate::model::file_analysis::Binding::Lexical(sid) => Some((sid, p.clone())),
                    _ => None,
                },
                _ => None,
            });
            let Some((var_id, place)) = place else {
                own.insert(*sub, false);
                continue;
            };
            let var = &self.symbols[var_id.0 as usize];
            let sub_sym = &self.symbols[sub.0 as usize];
            if crate::model::conventions::is_constructor_name(&sub_sym.name) {
                continue;
            }
            let owner = HashKeyOwner::Sub { package: sub_sym.package.clone(), name: sub_sym.name.clone() };
            let group = HashKeyOwner::Variable { name: var.name.clone(), def_scope: var.scope };
            let first = !returned.contains_key(&group);
            if first {
                groups.push((var_id, owner.clone()));
            }
            let holds = returned.entry(group).or_insert_with(|| owner.clone()).clone();
            // Only hash literals write the lexical, and its keys are this
            // sub's alone.
            let parameter = matches!(&var.detail, SymbolDetail::Variable { keys_of: Some(k), .. } if k.input.is_some());
            let written_by_literals = {
                let mut writes = self.bag.iter_attachment(&WitnessAttachment::Place(place)).peekable();
                let mut any = false;
                let all = writes.all(|v| match &v.payload {
                    WitnessPayload::Edge(value @ WitnessAttachment::Expr(_)) => {
                        any = true;
                        is_literal(&self.bag, value)
                    }
                    WitnessPayload::Reset => true,
                    _ => false,
                });
                all && any
            };
            let mine = holds == owner && !parameter && written_by_literals;
            let e = own.entry(*sub).or_insert(true);
            *e = *e && mine;
        }
        for (sub, mine) in own {
            if let SymbolDetail::Sub { returns_own_keys, .. } = &mut self.symbols[sub.0 as usize].detail {
                *returns_own_keys = mine;
            }
        }
        if returned.is_empty() {
            return;
        }
        let mut parameters: std::collections::HashSet<HashKeyOwner> = std::collections::HashSet::new();
        for (var, owner) in groups {
            let v = &self.symbols[var.0 as usize];
            if matches!(&v.detail, SymbolDetail::Variable { keys_of: Some(k), .. } if k.input.is_some()) {
                parameters.insert(HashKeyOwner::Variable { name: v.name.clone(), def_scope: v.scope });
            }
            self.give_group_role(var, |k| k.returned = Some(owner));
        }
        let mut minted: Vec<(String, Span, ScopeId, HashKeyOwner)> = Vec::new();
        let mut declared: std::collections::HashSet<(HashKeyOwner, String)> = std::collections::HashSet::new();
        for r in self.refs.iter() {
            if !matches!(r.kind, RefKind::HashKeyAccess { .. }) {
                continue;
            }
            let Some(group) = r.hash_key_owner().filter(|g| !parameters.contains(*g)) else { continue };
            let Some(owner) = returned.get(group).cloned() else { continue };
            if declared.insert((owner.clone(), r.target_name.clone())) {
                minted.push((r.target_name.clone(), r.span, r.scope, owner));
            }
        }
        for (key, span, scope, owner) in minted {
            if self.has_hash_key_def(&key, &owner) {
                continue;
            }
            let HashKeyOwner::Sub { package, .. } = &owner else { continue };
            let package = package.clone();
            let detail = SymbolDetail::HashKeyDef { owner, is_dynamic: false };
            self.add_symbol_in_scope(scope, key, SymKind::HashKeyDef, span, span, detail, Namespace::Language, package);
        }
    }

    /// Give a lexical's key group a role the syntax names for it.
    fn give_group_role(&mut self, var: SymbolId, set: impl FnOnce(&mut crate::model::file_analysis::KeysOf)) {
        if let SymbolDetail::Variable { keys_of, .. } = &mut self.symbols[var.0 as usize].detail {
            set(keys_of.get_or_insert_with(Default::default));
        }
    }

    pub(super) fn bind_collected_keys(&mut self) {
        use crate::model::file_analysis::InputSlot;
        let mut declared: std::collections::HashSet<(HashKeyOwner, String)> = std::collections::HashSet::new();
        let mut minted: Vec<(String, Span, ScopeId, HashKeyOwner)> = Vec::new();
        let mut groups: std::collections::HashMap<(String, ScopeId), HashKeyOwner> = std::collections::HashMap::new();
        for r in self.refs.iter() {
            if !matches!(r.kind, RefKind::HashKeyAccess { .. }) {
                continue;
            }
            let Some(HashKeyOwner::Variable { name, def_scope }) = r.hash_key_owner() else { continue };
            let scope = &self.scopes[def_scope.0 as usize];
            let Some(callable) = scope.owner.map(|id| &self.symbols[id.0 as usize]) else { continue };
            let SymbolDetail::Sub { params, .. } = &callable.detail else { continue };
            // `%args` collects the names a call passes; `$o` (`$o->{key}`)
            // holds the hash the argument at its place is. A guessed head
            // is the body's to read, so the build keys no input off it.
            let slot = match params.iter().enumerate().find(|(_, p)| p.name == *name) {
                Some((_, p)) if p.pass == ParamPass::RestNamed => InputSlot::Named,
                Some((j, p)) if matches!(p.pass, ParamPass::Positional | ParamPass::Either) && p.invocant == crate::model::file_analysis::Invocant::No => {
                    InputSlot::At(j as u16)
                }
                _ => continue,
            };
            let owner = HashKeyOwner::input_of(callable, &self.namespace_ranges).with_slot(slot);
            if declared.insert((owner.clone(), r.target_name.clone())) {
                minted.push((r.target_name.clone(), r.span, r.scope, owner.clone()));
            }
            groups.entry((name.clone(), *def_scope)).or_insert(owner);
        }
        for ((name, scope), owner) in groups {
            let var = self.symbols.iter().find(|s| s.scope == scope && s.name == name && matches!(s.kind, SymKind::Variable)).map(|s| s.id);
            if let Some(var) = var {
                self.give_group_role(var, |k| k.input = Some(owner));
            }
        }
        for (key, span, scope, owner) in minted {
            if self.has_hash_key_def(&key, &owner) {
                continue;
            }
            let package = match &owner {
                HashKeyOwner::Input { package, .. } => package.as_deref().map(str::to_string),
                HashKeyOwner::AnonInput { callable, .. } => self.symbols[callable.0 as usize].package.clone(),
                _ => continue,
            };
            let detail = SymbolDetail::HashKeyDef { owner, is_dynamic: false };
            self.add_symbol_in_scope(scope, key, SymKind::HashKeyDef, span, span, detail, Namespace::Language, package);
        }
        // A value call's keys are the keys of whatever callable the operand
        // holds, which is read at query time with the index in hand
        // (`held_callee`): every key binds to the call.
        for (args, operand) in std::mem::take(&mut self.pending_value_call_keys) {
            self.emit_call_arg_key_accesses(args, Gate::Deferred(crate::model::witnesses::RefIdx(operand as u32)), None, None);
        }
        for (args, call, name, here) in std::mem::take(&mut self.pending_call_arg_keys) {
            let pinned = self.refs[call].resolved_package().map(str::to_string);
            // A callee this file does not declare (imported, or another
            // package's) takes what its own file says: a key the local table
            // lacks binds to the call, and its owner is read off the call
            // with the index in hand.
            // A builtin or a keyword a framework installed (`extends`) is no
            // callable taking names: the framework reads its arguments. A
            // keyword whose names a plugin places is the installing module's
            // callable (`has x => (is => 'ro')` passes Moo's `has` its `is`).
            let at = self.import_scope_at(self.refs[call].span.start);
            let keyword = self.imports.keyword(at, &name);
            let granted = keyword
                .filter(|(_, k)| pinned.is_none() && k.names_at.is_some())
                .map(|(module, k)| (module.to_string(), k.names_at));
            let stated = granted.as_ref().and_then(|(_, at)| *at);
            let package = pinned.or_else(|| granted.map(|(module, _)| module)).or(here);
            let framework = crate::model::builtins::is_builtin(&name)
                || (keyword.is_some() && stated.is_none())
                || self.framework_read.contains(&args.id());
            let owner = HashKeyOwner::named_input(package, name);
            // Where the callee's names begin past a guessed head is the
            // callee body's to say: the read places them.
            let elsewhere = !framework && (!self.declares_input(&owner) || self.local_params_of(&owner).is_none());
            let gate = if elsewhere {
                Gate::StrictOrDefer(owner, crate::model::witnesses::RefIdx(call as u32))
            } else {
                Gate::Strict(owner)
            };
            self.emit_call_arg_key_accesses(args, gate, None, stated);
        }
    }

    pub(super) fn group_lexical_hash_keys(&mut self) {
        use crate::model::witnesses::WitnessAttachment;
        // Names the bag types at all — the measurement below separates a
        // known name the scope walk missed from an unattributable one.
        let typed_names: std::collections::HashSet<String> = if crate::util::ghost_stats::enabled() {
            self.bag
                .attachments()
                .filter_map(WitnessAttachment::variable_binding)
                .map(|b| self.binding_name(b).to_string())
                .collect()
        } else {
            Default::default()
        };

        // Build variable def lookup
        let mut var_defs: std::collections::HashMap<String, Vec<(ScopeId, SymbolId)>> =
            std::collections::HashMap::new();
        for sym in &self.symbols {
            if matches!(sym.kind, SymKind::Variable | SymKind::Field) {
                var_defs
                    .entry(sym.name.clone())
                    .or_default()
                    .push((sym.scope, sym.id));
            }
        }

        for r in self.refs.iter_mut() {
            if let RefKind::HashKeyAccess { ref var_text, .. } = r.kind {
                if r.hash_key_owner().is_some() { continue; }

                let vt = var_text.clone();

                // The lexical the key's hash is. Whose keys they are — the
                // class its type names — is read at query time, with the
                // index (`FileAnalysis::key_owner`).
                if let Some(defs) = var_defs.get(&vt) {
                    // Find the innermost declaration before this ref
                    for sid in crate::model::file_analysis::lookup_chain(&self.scopes, r.scope).scopes() {
                        if let Some((def_scope, _sym_id)) = defs.iter().find(|(s, _)| *s == sid) {
                            r.bind_hash_key_owner(HashKeyOwner::Variable {
                                name: vt.clone(),
                                def_scope: *def_scope,
                            });
                            break;
                        }
                    }
                }

                // MEASUREMENT: a ref that reaches here with no owner is the
                // "unowned" class — 17.4% of hash-key refs on CPAN, 54.7% on
                // Koha. Classify WHY, to separate a genuine gap (the fact was
                // available and the scope/point test missed it) from a design
                // (nothing in this file could have attributed it).
                if crate::util::ghost_stats::enabled() && r.hash_key_owner().is_none() {
                    let known_tc = typed_names.contains(&vt);
                    let known_def = var_defs.contains_key(&vt);
                    crate::util::ghost_stats::count("unowned.total");
                    if crate::model::conventions::is_conventional_invocant_name(&vt) {
                        crate::util::ghost_stats::count("unowned.self_like");
                    }
                    if !vt.starts_with(['$', '@', '%']) {
                        crate::util::ghost_stats::count("unowned.not_a_variable");
                        if vt.is_empty() {
                            crate::util::ghost_stats::count("unowned.notvar_empty");
                        } else {
                            crate::util::ghost_stats::count_distinct("unowned.notvar_shape", &vt);
                            crate::util::ghost_stats::count("unowned.notvar_shape");
                        }
                    }
                    match (known_tc, known_def) {
                        // The name IS known here; only the scope-chain / point
                        // test rejected it. That is the gap-shaped bucket.
                        (true, _) => crate::util::ghost_stats::count("unowned.tc_known_scope_missed"),
                        (false, true) => {
                            crate::util::ghost_stats::count("unowned.def_known_scope_missed")
                        }
                        // Nothing in this file mentions the name as a typed
                        // value or a declaration — genuinely unattributable.
                        (false, false) => crate::util::ghost_stats::count("unowned.name_unknown"),
                    }
                }
            }
        }
    }
}
