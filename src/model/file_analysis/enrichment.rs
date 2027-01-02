//! Cross-file enrichment and dispatch application: imported-type propagation,
//! gated emissions, dispatch/guard resolution, enrichment indices.

use super::*;
use crate::model::witnesses::{BagType, Reads, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
use crate::solver::value::questions::verdicts::IsA;

/// How many copies (`my $y = $x`) `hoped_read` follows back to the read.
const MAX_HOPED_COPIES: usize = 8;

impl FileAnalysis {
    /// The enrichment half of loader-config param typing
    /// (`prompt-long-distance.md`): for each parameter a
    /// load's config goes to, gather the config-arg shapes from every caller's
    /// `PluginLoad` facts and push the agreed type as a TC. Honesty
    /// gate: callers here are ENUMERABLE BY CONSTRUCTION (the loader
    /// facts name this module); when they agree on no one shape (or there
    /// are none) the param takes the rule's static type instead.
    fn apply_loader_config_params(&mut self, module_index: Option<&dyn CrossFileLookup>) {
        if self.loader_config_params.is_empty() {
            return;
        }
        let Some(idx) = module_index else { return };
        // every package name this file declares, for FQ + tail matching
        // (name, leaf): a loader may name a package by either.
        let my_packages: Vec<(String, String)> = self
            .symbols
            .every()
            .filter(|s| matches!(s.kind, SymKind::Package | SymKind::Class))
            .map(|s| (s.name.clone(), split_qualified(&s.name, self.names()).1.to_string()))
            .collect();
        let matches_me = |load_name: &str| -> bool {
            my_packages.iter().any(|(p, leaf)| p == load_name || leaf == load_name)
        };

        let markers = self.loader_config_params.clone();
        for m in &markers {
            // re-gate: the marker's package must still isa the
            // declaring role/class (same condition the static gated
            // path checks at query time)
            let pkg = self.scopes.get(m.scope.0 as usize).and_then(|sc| sc.package.clone());
            let Some(pkg) = pkg else { continue };
            if !self.class_isa(&pkg, &m.slot.class, module_index) {
                continue;
            }
            let mut shapes: Vec<InferredType> = Vec::new();
            idx.for_each_loader_shape(&mut |load_name, slot, t| {
                if *slot == m.slot && matches_me(load_name) {
                    shapes.push(t.clone());
                }
            });
            // Every caller's shape, joined: keyed hashes keep every key any
            // caller passes. Callers that agree on no one shape leave what
            // the rule states.
            let agreed: Option<WitnessPayload> = crate::model::file_analysis::join_all(&shapes, &self.type_order(module_index))
                .filter(InferredType::is_settled)
                .map(|t| WitnessPayload::InferredType(BagType::of(t)))
                .or_else(|| m.fallback.clone().map(Into::into));
            let Some(agreed) = agreed else { continue };
            // Anchored at the parameter's binding token (a write marker at
            // its declaration retires what lies strictly before it), else
            // the scope's start.
            let at = self
                .binding_site_of(&m.variable, m.scope)
                .or_else(|| self.scopes.get(m.scope.0 as usize).map(|sc| sc.span.start))
                .unwrap_or(Point { row: 0, column: 0 });
            let span = Span { start: at, end: at };
            self.push_bound_witness(Witness {
                attachment: WitnessAttachment::Variable { name: m.variable.clone(), scope: m.scope },
                source: WitnessSource::Builder("type_constraint".into()),
                payload: agreed,
                span,
            });
        }
    }

    /// Which of this file's [`GatedEmission`]s fire under `module_index`,
    /// one verdict per emission: each asks its [`Question`], so a file read
    /// late converges to one built with its ancestry known. Emissions
    /// asking the same question (one DBIC class's `add_columns` +
    /// relationships) ask it once.
    pub fn gate_verdicts(&self, module_index: Option<&dyn CrossFileLookup>) -> Vec<GateVerdict> {
        let facts = InFile { fa: self, index: module_index };
        let mut asked: Vec<(Question, bool)> = Vec::new();
        let mut ask = |question: Question| {
            if let Some((_, fires)) = asked.iter().find(|(q, _)| *q == question) {
                return *fires;
            }
            let fires = question.decide(&facts) == Verdict::Yes;
            asked.push((question, fires));
            fires
        };
        self.plugin
            .gated_emissions
            .iter()
            .map(|em| {
                let trigger_holds = em.trigger.as_ref().is_none_or(|t| {
                    let receiver = t.receiver.and_then(|span| self.receiver_class_at(span, module_index));
                    ask(t.question_of(&em.package)) || receiver.as_deref().is_some_and(|c| ask(t.question_of(c)))
                });
                let fires = trigger_holds
                    && em.receiver_isa.as_ref().is_none_or(|r| self.receiver_isa(r, module_index));
                if fires { GateVerdict::Fires } else { GateVerdict::Held }
            })
            .collect()
    }

    /// The class each receiver owner's expression (`receiver_owners`) has
    /// under `module_index`, aligned with that list.
    pub fn receiver_owner_classes(&self, module_index: Option<&dyn CrossFileLookup>) -> Vec<Option<String>> {
        self.plugin.receiver_owners.iter().map(|&at| self.receiver_class_at(at, module_index)).collect()
    }

    /// Whether the value at `gate.at` isa `gate.class` under `module_index`:
    /// any arm of its type passing does. An untyped value does not.
    pub fn receiver_isa(&self, gate: &ReceiverIsa, module_index: Option<&dyn CrossFileLookup>) -> bool {
        let Some(t) = self.expr_top(gate.at, module_index) else { return false };
        t.classes(&self.classes_in_reach(module_index))
            .anywhere()
            .any(|c| !c.is_empty() && self.class_isa(c, &gate.class, module_index))
    }

    /// This file's plugin loads under `module_index`: each whose receiver
    /// isa its loader's class (an untyped receiver holds), with the config
    /// value it passes typed. The load facts themselves are candidates
    /// (demand, Surface); a reader that acts on a load asks here.
    pub fn settled_loads(&self, module_index: Option<&dyn CrossFileLookup>) -> Vec<SettledLoad> {
        self.plugin
            .loads
            .iter()
            .filter(|l| l.receiver.as_ref().is_none_or(|r| self.receiver_isa(r, module_index)))
            .map(|l| SettledLoad {
                name: l.name.clone(),
                config: l.config.as_ref().and_then(|c| Some((c.to.clone(), self.expr_type_whole(c.at, module_index)?))),
            })
            .collect()
    }

    fn receiver_class_at(&self, span: Span, module_index: Option<&dyn CrossFileLookup>) -> Option<String> {
        self.expr_top(span, module_index).and_then(|t| t.class_name_lenient().map(str::to_string))
    }

    /// Both halves of a reader's copy under `module_index`: the gates, and
    /// the receiver owners settled.
    #[cfg(test)]
    pub fn view_verdicts(&self, module_index: Option<&dyn CrossFileLookup>) -> ViewVerdicts {
        ViewVerdicts { gates: self.gate_verdicts(module_index), receivers: Some(self.receiver_owner_classes(module_index)) }
    }

    /// Settle this file's receiver owners against `module_index`: what an
    /// editor is served. Kept out of enrichment, which builds copies for
    /// type queries that never read a handler's owner.
    pub fn settle_receivers_with(&mut self, module_index: Option<&dyn CrossFileLookup>) {
        if self.plugin.receiver_owners.is_empty() {
            return;
        }
        let receivers = self.receiver_owner_classes(module_index);
        self.settle_receiver_owners(&receivers);
    }

    /// Whether a reader's copy of this file differs from the build: it has
    /// gated emissions or receiver owners to decide.
    pub fn has_view_verdicts(&self) -> bool {
        !self.plugin.gated_emissions.is_empty() || !self.plugin.receiver_owners.is_empty()
    }

    /// Whether deciding this file's gates reads the witness bag: an
    /// emission that names its receiver types that expression.
    pub fn gates_read_the_bag(&self) -> bool {
        self.plugin
            .gated_emissions
            .iter()
            .any(|em| em.receiver_isa.is_some() || em.trigger.as_ref().is_some_and(|t| t.receiver.is_some()))
    }

    /// Every gated emission's content as if each gate fired. The producer
    /// feeds (ref/sym rows, the reverse index, bridges) index these as
    /// CANDIDATES; whether a gate holds is asked where a copy is handed to a
    /// reader, so a candidate the gate refuses costs a wasted decode, never
    /// a wrong answer.
    pub fn gated_candidates(&self) -> GatedMint {
        self.mint_gated(|_| GateVerdict::Fires)
    }

    /// The symbols a listing adds to this file under `verdicts`, with no
    /// view built. A symbol-evicted copy cannot dedup them against its own
    /// symbols; a listing dedups its results.
    pub fn shown_gated_symbols(&self, verdicts: &ViewVerdicts) -> Vec<Symbol> {
        let mut symbols = self.mint_gated(|i| verdicts.gates.get(i).copied().unwrap_or(GateVerdict::Held)).symbols;
        let sites = &self.plugin.receiver_owners;
        let class_of = |at: Span| verdicts.receivers.as_ref()?.get(sites.iter().position(|s| *s == at)?).cloned().flatten();
        for s in &mut symbols {
            if let Some(owner) = s.detail.owning_handler_mut() {
                owner.settle(&class_of);
            }
        }
        symbols
    }

    /// Every name a gated emission could add to this file, as the rows key
    /// them: its own presence rows (`held`), so a retrieval that must not
    /// miss a view finds the file without the base rows claiming the names.
    pub fn held_row_names(&self) -> Vec<String> {
        if self.plugin.gated_emissions.is_empty() {
            return Vec::new();
        }
        let names = &self.pack.names;
        let mint = self.gated_candidates();
        let mut out: Vec<String> = mint.refs.iter().map(|r| r.match_key(names)).collect();
        for s in &mint.symbols {
            out.push(s.name.clone());
            out.push(crate::model::conventions::name_match_key(&s.name, names));
        }
        out.sort();
        out.dedup();
        out
    }

    /// Everything the relational rows store of this file; `None` from a copy
    /// a part was stripped from, whose rows would state less than the file.
    pub fn row_seeds(&self) -> Option<RowSeeds> {
        let rows = || RowSeeds { refs: self.ref_row_seeds(), syms: self.sym_row_seeds(), held: self.held_row_names(), calls: self.call_sites() };
        self.is_fully_resident().then(rows)
    }

    /// A copy applied under `verdicts`: the view of a gated file. The
    /// applied content sits above the enrichment baselines, so a later
    /// enrichment of the copy truncates and re-applies it; receiver owners
    /// are settled in place, and re-settling overwrites.
    pub fn with_view_verdicts(&self, verdicts: &ViewVerdicts) -> FileAnalysis {
        let mut copy = self.clone();
        copy.apply_view_verdicts(verdicts);
        copy.rebuild_enrichment_indices();
        copy.settle_bag(true);
        copy
    }

    fn apply_view_verdicts(&mut self, verdicts: &ViewVerdicts) {
        self.apply_gated_emissions(&verdicts.gates);
        if let Some(receivers) = &verdicts.receivers {
            self.settle_receiver_owners(receivers);
        }
    }

    fn apply_gated_emissions(&mut self, verdicts: &[GateVerdict]) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        if self.plugin.gated_emissions.is_empty() {
            return;
        }
        let built = self.symbols.len();
        let mint = self.mint_gated(|i| verdicts.get(i).copied().unwrap_or(GateVerdict::Held));
        for sym in mint.symbols {
            self.symbols.push(sym, &self.scopes);
        }
        // Where a minted callable takes its name over from one the build
        // declared, the name's member answers with it.
        let mut answers: Vec<Witness> = Vec::new();
        for sym in self.symbols.since(built) {
            let callable = matches!(sym.kind, SymKind::Method | SymKind::Sub) && !sym.flags.stands_behind();
            let Some(class) = sym.package.as_deref().filter(|_| callable) else { continue };
            if self.symbols.callables_in(&sym.name, Some(class)).nth(1).is_some() {
                answers.push(Witness {
                    attachment: WitnessAttachment::returns_of(class.to_string(), sym.name.clone()),
                    source: WitnessSource::Builder("gated_declaration".into()),
                    payload: WitnessPayload::Edge(WitnessAttachment::Symbol(sym.id)),
                    span: sym.span,
                });
            }
        }
        for r in mint.refs {
            self.refs.push(r);
        }
        for w in mint.witnesses.into_iter().chain(answers) {
            let behind = matches!((&w.attachment, &w.payload), (WitnessAttachment::Member { .. }, WitnessPayload::Edge(WitnessAttachment::Symbol(id)))
                if self.symbol(*id).flags.stands_behind());
            if !behind {
                self.witnesses.push(w);
            }
        }
    }

    /// The symbols, refs and witnesses the emissions `fires` selects add to
    /// this file, minted as the builder would have: positional `SymbolId`s
    /// after the current symbols, and never a second copy of a symbol
    /// already present (the builder's `apply_emit_action` dedup).
    fn mint_gated(&self, verdict: impl Fn(usize) -> GateVerdict) -> GatedMint {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let mut mint = GatedMint::default();
        let mut minted: HashSet<(&str, SymKind, Option<String>, &str, Option<Span>)> = HashSet::new();
        for (i, em) in self.plugin.gated_emissions.iter().enumerate() {
            let verdict = verdict(i);
            if !verdict.fires() {
                continue;
            }
            let (symbols, refs) = (&em.symbols, &em.refs);
            let scope = self.scope_at(em.scope_point).unwrap_or(ScopeId(0));
            let ns = Namespace::framework(em.plugin_id.clone());
            for gs in symbols {
                let pkg = gs.home.clone().or_else(|| Some(em.package.clone()));
                // A callable's name may be declared again, and the last one
                // holds it: only the same site's is a copy.
                let site = matches!(gs.kind, SymKind::Method | SymKind::Sub).then_some(gs.span);
                let held = self
                    .symbols
                    .named_in(&gs.name, pkg.as_deref())
                    .any(|s| s.kind == gs.kind && s.namespace == ns && site.is_none_or(|at| s.span == at));
                if held || !minted.insert((&gs.name, gs.kind, pkg.clone(), &em.plugin_id, site)) {
                    continue;
                }
                let id = SymbolId((self.symbols.len() + mint.symbols.len()) as u32);
                mint.symbols.push(Symbol {
                    id,
                    name: gs.name.clone(),
                    kind: gs.kind,
                    span: gs.span,
                    selection_span: gs.selection_span,
                    scope,
                    package: pkg.clone(),
                    detail: gs.detail.clone(),
                    namespace: ns.clone(),
                    presentation: gs.presentation.clone(),
                    attributes: Vec::new(),
                    // A plugin names what it emits as Perl names it, so the
                    // name says what the builder's mint says it does.
                    flags: crate::model::conventions::sub_flags(gs.kind, &gs.name, &gs.detail) | gs.installed,
                    member_space: None,
                    declared_with: None,
                    deref_stack: Vec::new(),
                    arity: None,
                    in_force: None,
                });
                if let Some(rt) = &gs.return_type {
                    // Plugin-priority `Symbol(sid) → Code`, matching
                    // the builder's Method emit, plus the
                    // `Member{package,name}` mirror the fold writeback
                    // would have pushed so cross-file return-type queries
                    // resolve the relationship shape.
                    mint.witnesses.push(Witness {
                        attachment: WitnessAttachment::Symbol(id),
                        source: WitnessSource::Plugin(em.plugin_id.clone()),
                        payload: rt.clone().into(),
                        span: gs.span,
                    });
                    if matches!(gs.kind, SymKind::Method | SymKind::Sub) {
                        if let Some(class) = &pkg {
                            mint.witnesses.push(Witness {
                                attachment: WitnessAttachment::returns_of(class.clone(), gs.name.clone()),
                                source: WitnessSource::Plugin(em.plugin_id.clone()),
                                payload: WitnessPayload::Edge(WitnessAttachment::Symbol(id)),
                                span: gs.span,
                            });
                        }
                    }
                }
            }
            for gr in refs {
                // The edge the build's fold gives a plugin call it applies
                // directly (`emit_method_call_return_edges`): the call is
                // looked up on its declared class, never on its receiver.
                if let (Some(class), RefKind::MethodCall { .. }) = (&gr.declared_class, &gr.kind) {
                    let at = self.refs.len() + mint.refs.len();
                    let name = crate::model::conventions::MethodToken::parse(&gr.target_name).name().to_string();
                    mint.witnesses.push(Witness {
                        attachment: WitnessAttachment::Expression(crate::model::witnesses::RefIdx(at as u32)),
                        source: WitnessSource::Builder("method_call_return".into()),
                        payload: WitnessPayload::Invoke {
                            callee: crate::model::witnesses::Callee::Method {
                                constructs: crate::model::conventions::is_constructor_name(&name),
                                name,
                                lookup: crate::model::witnesses::Lookup::Named(class.clone()),
                                beside: false,
                            },
                            receiver: None,
                            args: None,
                            demand: None,
                        },
                        span: gr.span,
                    });
                }
                mint.refs.push(Ref {
                    kind: gr.kind.clone(),
                    span: gr.span,
                    scope,
                    target_name: gr.target_name.clone(),
                    access: gr.access,
                    binding: gr.binding.clone(),
                    folded_from: None,
                    arg_count: None,
                    evaluated_before: None,
                });
            }
        }
        mint
    }

}

impl FileAnalysis {
    /// What an editor is served: the type enrichment plus the receiver
    /// owners settled. Call after building, when the module index is
    /// available.
    pub fn enrich_imported_types_with_keys(
        &mut self,
        module_index: Option<&dyn CrossFileLookup>,
    ) {
        self.enrich_types(module_index);
        self.settle_receivers_with(module_index);
    }

    /// The type half of enrichment alone: what the overlay's copies, read
    /// only by type queries, need.
    pub fn enrich_types(&mut self, module_index: Option<&dyn CrossFileLookup>) {
        self.push_enriched_types(module_index);
        self.settle_bag(true);
    }

    fn push_enriched_types(&mut self, module_index: Option<&dyn CrossFileLookup>) {
        crate::util::ghost_stats::count("enrich_imported_types_with_keys");
        // Enrichment is a walk (`docs/adr/resolution-session.md`): every
        // caller gets the candidate memo and the budget, nested callers ride
        // the outer session.
        let _session = crate::model::witnesses::ResolutionSession::enter(module_index);
        // Truncate back to baseline so repeated enrichment doesn't
        // accumulate duplicates.
        self.symbols.truncate_to_baseline(&self.scopes);
        self.witnesses.truncate(self.base_witness_count);
        self.refs.truncate_to_baseline();

        // Dispatch promotion is NOT done here: gated candidates resolve at
        // query time (`applicable_dispatches`), so a `$minion->enqueue('T')`
        // surfaces by the receiver's type whether or not its file is open.
        // See `docs/adr/receiver-gated-dispatch.md`.

        // Re-fire plugin pattern emissions whose class trigger the
        // build couldn't confirm against LOCAL ancestry (DBIC result classes
        // reaching `DBIx::Class` through a cross-file intermediate base).
        // Runs first so the synthesized symbols exist for the rest of the
        // pass and the final `rebuild_enrichment_indices`. See `GatedEmission`.
        let verdicts = self.gate_verdicts(module_index);
        self.apply_gated_emissions(&verdicts);

        // Loader-config param typing: join my `loader_config_params`
        // markers with caller-side `PluginLoad` facts across the index.
        self.apply_loader_config_params(module_index);

        // Does an IMPORT ever collide with an ancestor's method of the
        // same name? That is the one case where folding imports into the
        // package-symbol chase would be actively WRONG rather than merely
        // generous: Perl resolves a name in the package's OWN stash — which
        // is where `import` aliased it — before consulting @ISA, for plain
        // calls and method calls alike. A chase that reaches the ancestor
        // first returns the wrong sub for code that runs correctly.
        if crate::util::ghost_stats::probe("shadow") {
            crate::util::ghost_stats::count("shadow.file");
            crate::util::ghost_stats::add_n(
                "shadow.imports_len", self.imports.len() as u64);
            for import in self.imports.in_own_scopes() {
                crate::util::ghost_stats::count("shadow.import_seen");
                let pkg = &import.package;
                if import.explicit_symbols().is_empty() {
                    // Bare `use M;` — the names live in M's @EXPORT, so the
                    // collision set is not enumerable from this file alone.
                    crate::util::ghost_stats::count("shadow.bare_use_unknowable");
                    continue;
                }
                for sym in import.explicit_symbols() {
                    crate::util::ghost_stats::count("shadow.imported_name");
                    match self.resolve_method_in_ancestors(
                        pkg, &sym.local_name, module_index)
                    {
                        Some(MethodResolution::Local { class, .. })
                        | Some(MethodResolution::CrossFile { class, .. })
                            if class != *pkg =>
                        {
                            crate::util::ghost_stats::count("shadow.COLLIDES");
                            crate::util::ghost_stats::count_distinct(
                                "shadow.collision_shapes",
                                &format!("{pkg}|{}|{class}", sym.local_name),
                            );
                        }
                        _ => crate::util::ghost_stats::count("shadow.clear"),
                    }
                }
            }
        }
        // Nothing of an imported sub is copied here. What a call to it gives
        // is the call's `Expr`, read with the index and the call's own
        // arguments, and whose keys that value has is `key_owner`'s.

        self.rebuild_enrichment_indices();
    }

    #[cfg(test)]
    pub(crate) fn push_type_constraint(&mut self, tc: TypeConstraint) {
        self.push_bound_witness(tc.witness(WitnessSource::Builder("type_constraint".into())));
    }

    /// Push a witness, a variable's keyed to its binding.
    fn push_bound_witness(&mut self, mut w: Witness) {
        bind_variable_witness(&mut w, &self.scopes, |n, at, sc| self.variable_binding_of(n, at, sc));
        self.witnesses.push(w);
    }

    /// Resolve one gated dispatch candidate against its receiver, AT QUERY
    /// TIME. Receiver resolution is two-tier: the build-time `receiver_class`
    /// hint (a locally-constructed `My::Minion->new`, a typed `has`-attribute)
    /// when present, else cross-file resolution of the call's invocant via
    /// `resolve_receiver` with the module index — which lights up
    /// helper-/attribute-returned receivers (`$c->minion->enqueue`,
    /// `$self->_minion->enqueue`) that only type once other modules are in
    /// scope. The gate (`isa target_class`) is applied by `resolve_for`; the
    /// caller never reads the inner candidate without it.
    fn resolve_dispatch_candidate<'a>(
        &'a self,
        gated: &'a ProvisionalDispatch,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> GateResult<&'a DispatchCandidate> {
        // A union receiver applies the handler when any arm passes the gate.
        let mut out = GateResult::ReceiverUntyped;
        for recv in self.dispatch_receiver_classes(gated, module_index).anywhere() {
            match gated.resolve_for(Some(recv), &self.packages, module_index) {
                applies @ GateResult::Applies(_) => return applies,
                other => out = other,
            }
        }
        out
    }

    /// Resolve the receiver classes for a gated dispatch candidate: its
    /// receiver expression's value, else the call's invocant via the
    /// MethodCall ref at `call_span`, both read with the asker's index. Uses
    /// only the gate-input accessors, never the gated handler payload.
    fn dispatch_receiver_classes(
        &self,
        gated: &ProvisionalDispatch,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> ReceiverClasses {
        if let Some(span) = gated.receiver() {
            return self
                .expr_top(span, module_index)
                .map(|t| t.classes(&self.classes_in_reach(module_index)))
                .unwrap_or_default();
        }
        let call_span = gated.call_span();
        let dispatcher = gated.dispatcher();
        self.refs
            .starting_at(call_span.start)
            .find(|r| {
                r.span == call_span
                    && r.target_name == dispatcher
                    && matches!(r.kind, RefKind::MethodCall { .. })
            })
            .map(|r| self.receiver_classes(r, module_index, ReceiverPolicy::Navigate))
            .unwrap_or_default()
    }

    /// Query-time handler call-sites in THIS file: every gated dispatch
    /// candidate whose receiver isa-resolves the gate, projected to the data
    /// `refs_to` and goto-def need. The single seam for both — `resolve.rs`
    /// (handler references) and dispatch goto-def call it, so they can't
    /// drift. Candidates ride the cache; resolution is lazy, so non-open
    /// workspace/dependency files surface exactly like open ones
    /// (`docs/adr/receiver-gated-dispatch.md`).
    pub fn applicable_dispatches(
        &self,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<AppliedDispatch> {
        // Avoid double-counting a site the emit-hook path already materialized
        // as a real `DispatchCall` ref (files whose triggers fired).
        let materialized: HashSet<(Point, Point, String)> = self
            .refs
            .every()
            .filter_map(|r| match &r.kind {
                RefKind::DispatchCall { dispatcher, .. } => {
                    Some((r.span.start, r.span.end, dispatcher.clone()))
                }
                _ => None,
            })
            .collect();
        let mut out = Vec::new();
        for gated in &self.provisional_dispatches {
            if let GateResult::Applies(c) = self.resolve_dispatch_candidate(gated, module_index) {
                if materialized.contains(&(c.span.start, c.span.end, c.dispatcher.clone())) {
                    continue;
                }
                out.push(AppliedDispatch {
                    name: c.name.clone(),
                    span: c.span,
                    owner: c.owner.clone(),
                    qualifier: c.qualifier.clone(),
                });
            }
        }
        out
    }

    /// The applicable dispatch at a cursor point, if the cursor sits on a
    /// gated dispatch verb call whose receiver isa-resolves. Drives
    /// query-time dispatch goto-def — the same gate as `applicable_dispatches`,
    /// so an open file with a cross-file receiver resolves the handler without
    /// any eagerly-materialized `DispatchCall` ref. Matches on either the
    /// name-arg span or the whole-call span so the cursor anywhere on the
    /// `verb('name')` call lands.
    pub fn dispatch_at(
        &self,
        point: Point,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<AppliedDispatch> {
        for gated in &self.provisional_dispatches {
            // `call_span` (a gate-input accessor) spans the whole `verb('name')`
            // call, so it covers the name-arg too — cheap cursor pre-filter
            // before resolving the gate.
            if !contains_point(&gated.call_span(), point) {
                continue;
            }
            // Only the handler's name is the dispatch: an argument the call
            // passes the handler is the handler's to resolve.
            if let GateResult::Applies(c) = self.resolve_dispatch_candidate(gated, module_index) {
                if !contains_point(&c.span, point) {
                    continue;
                }
                return Some(AppliedDispatch {
                    name: c.name.clone(),
                    span: c.span,
                    owner: c.owner.clone(),
                    qualifier: c.qualifier.clone(),
                });
            }
        }
        None
    }

    /// Which read left the hoped-for value a deref's receiver holds: the
    /// subject's own last step where it is a part (`$x->[3]->m`), else the
    /// read the variable was last assigned from (`my $u = $users->[0]`).
    /// `None` when the value came from anywhere else (a call's return).
    pub fn hoped_read(&self, subject: &Place, at: Point) -> Option<HopedRead> {
        use crate::model::witnesses::{ProjectionStep, WitnessAttachment, WitnessPayload};
        // A copy (`my $y = $x`) hands on the read it was copied from, so
        // the walk follows copies back, as far as `MAX_HOPED_COPIES`.
        let (mut subject, mut at) = (subject.clone(), at);
        for _ in 0..=MAX_HOPED_COPIES {
            if let Some(step) = subject.path.iter().rev().find(|s| !matches!(s, PathStep::Deref)) {
                return match step {
                    PathStep::Array(_) => Some(HopedRead::Index),
                    PathStep::Hash(_) | PathStep::Member(_) => Some(HopedRead::Key),
                    PathStep::Deref => None,
                };
            }
            let Binding::Lexical(sid) = &subject.root else { return None };
            let sym = self.symbols().get(sid.0 as usize)?;
            let edge = self
                .flow_edges
                .iter()
                .filter(|e| e.target_name == sym.name && e.target_scope == sym.scope && e.target_at <= at)
                .max_by_key(|e| e.target_at)?;
            let from = match &edge.extraction {
                Extraction::Positional(_) | Extraction::Slurpy(_) => return Some(HopedRead::Index),
                Extraction::KeyOf(_) => return Some(HopedRead::Key),
                Extraction::Cleared | Extraction::Rebind => return None,
                Extraction::Whole | Extraction::HeldOr => {
                    let mut copied = None;
                    for w in self.witnesses.iter_attachment(&WitnessAttachment::Expr(edge.source)) {
                        match &w.payload {
                            WitnessPayload::Projected { step: ProjectionStep::ArrayIndex(_) | ProjectionStep::Slot(_) | ProjectionStep::Tail(_), .. } => return Some(HopedRead::Index),
                            WitnessPayload::Projected { step: ProjectionStep::HashKey(_) | ProjectionStep::ValueHop { .. }, .. } => return Some(HopedRead::Key),
                            WitnessPayload::Edge(WitnessAttachment::Place(p)) if copied.is_none() => copied = Some((**p).clone()),
                            _ => {}
                        }
                    }
                    copied?
                }
            };
            at = edge.source.start;
            subject = from;
        }
        None
    }

    /// Every scalar-receiver dereference in this file, paired with the
    /// receiver's **narrowed** type at the use point. The one lattice read
    /// the undef/Optional/shape diagnostics (D1/D2/D6,
    /// `docs/adr/narrowing-diagnostics.md`) consume — each is a filter
    /// over this stream that asks the type, never the syntax (rule #10).
    ///
    /// A site is included only when the receiver's type resolves; an
    /// unresolvable receiver is omitted (honest silence — the diagnostics
    /// built on top miss it rather than guess). All four arrow forms are
    /// covered: method (`$x->m`) and hash (`$x->{k}`) carry a receiver-typed
    /// ref; array (`$x->[i]`) and code (`$x->()`) carry none, so the builder
    /// records them as `arrow_deref_sites` and this query merges the two
    /// sources. A receiver is a variable or a part of one (`$x->{k}->()`);
    /// a value receiver (`f()->[0]`) is skipped, since nothing narrows it.
    pub fn deref_receiver_sites(
        &self,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<DerefSite> {
        use crate::model::conventions::InvocantText;
        let mut out = Vec::new();
        for r in self.refs().every() {
            let (receiver, form, place, dies_on_undef) = match &r.kind {
                RefKind::MethodCall { invocant, .. } | RefKind::FieldAccess { invocant, .. } => {
                    // Only a scalar invocant can be undef/Optional; a
                    // bareword/`__PACKAGE__`/chain/bridged receiver never
                    // narrows here.
                    // TODO(element-receiver-lints): a call on a part of a
                    // variable (`$u[3]->name`, `$h{b}->name`) keeps its place
                    // only where a narrowing values it (`pipeline.rs`), so it
                    // is never a site here and `unchecked-index` /
                    // `unchecked-key` miss it. Rule: such a receiver is a
                    // site, typed by its invocant's `Expr` witness, its read
                    // named by its last place step as `hoped_read` does.
                    let Some(name) = invocant.as_name() else { continue };
                    if !matches!(name.classify(), InvocantText::Scalar(_)) {
                        continue;
                    }
                    let place = invocant.place().cloned();
                    (name.to_string(), DerefForm::Method(r.target_name.clone()), place, true)
                }
                // A scalar `var_text` is the arrow form `$x->{k}`; the direct
                // `$h{k}` form's base is the named hash, which can't be an
                // undef *receiver* (and won't type as Undef/Optional anyway).
                // A literal's key reaches nothing through the variable.
                RefKind::HashKeyAccess { var_text, dies_on_undef, literal: false } if var_text.starts_with('$') => {
                    (var_text.clone(), DerefForm::HashKey, None, *dies_on_undef)
                }
                _ => continue,
            };
            let subject = match place {
                Some(place) => place,
                None => {
                    let scope = self.scope_at(r.span.start).unwrap_or(ScopeId(0));
                    Place::variable(self.variable_binding_of(&receiver, r.span.start, scope).0)
                }
            };
            if let Some(ty) = self.place_type_reading(&subject, r.read_point(), module_index, Reads::Top) {
                out.push(DerefSite {
                    span: r.span,
                    receiver,
                    subject,
                    point: r.read_point(),
                    receiver_ty: ty,
                    form,
                    dies_on_undef,
                });
            }
        }
        // Derefs with no typed ref naming their receiver; the builder
        // records them so they join the same stream.
        for s in &self.arrow_deref_sites {
            let subject = (*s.place).clone();
            if let Some(ty) = self.place_type_reading(&subject, s.read_point(), module_index, Reads::Top) {
                out.push(DerefSite {
                    span: s.span,
                    receiver: s.receiver.clone(),
                    subject,
                    point: s.read_point(),
                    receiver_ty: ty,
                    form: s.form.clone(),
                    dies_on_undef: s.dies_on_undef,
                });
            }
        }
        out
    }

    /// Each class test ([`AccessKind::Test`]) naming a class nothing
    /// declares, where a class that is declared has nearly its name: the
    /// same but for case (`B::Special`, `B::SPECIAL`), or the same last part
    /// at the same depth under the same top (`PPI::Token::Subscript`,
    /// `PPI::Structure::Subscript`). An undeclared name with no such
    /// neighbour is most often a module not installed or a class made at run
    /// time, so it says nothing (`docs/adr/class-tests.md`).
    pub fn misspelled_class_tests(&self, module_index: Option<&dyn CrossFileLookup>) -> Vec<MisspelledClass> {
        use super::split_qualified;
        use crate::model::conventions::nearly_same_name;
        use std::collections::{BTreeMap, HashMap};
        let names = self.names();
        let declared = |c: &str| super::ancestry::class_declared(c, self.symbols(), module_index);
        // The namespace is asked first: its file is often what declares the
        // class, and asking lands it.
        let missing: Vec<&Ref> = self
            .refs()
            .every()
            .filter(|r| r.access == AccessKind::Test)
            .filter(|r| split_qualified(&r.target_name, names).0.is_some_and(|ns| !ns.is_empty() && declared(ns)))
            .filter(|r| !declared(&r.target_name))
            .collect();
        let Some(index) = module_index.filter(|_| !missing.is_empty()) else { return Vec::new() };
        let leaf = |name: &str| split_qualified(name, names).1.to_lowercase();
        // One pass over the names, however many tests ask. A class given its
        // parents by name (`@B::SPECIAL::ISA = ...`) has no `package` to be
        // declared by, and is there all the same.
        let mut alike: HashMap<String, BTreeMap<String, bool>> =
            missing.iter().map(|r| (leaf(&r.target_name), Default::default())).collect();
        let mut meet = |name: &str, extends: bool| {
            if let Some(alike) = alike.get_mut(&leaf(name)) {
                *alike.entry(name.to_string()).or_default() |= extends;
            }
        };
        index.for_each_class_name(&mut |name| meet(name, false));
        let mut extending = |fa: &FileAnalysis| {
            fa.package_parent_edges().filter(|(_, parents)| !parents.is_empty()).for_each(|(c, _)| meet(c, true))
        };
        extending(self);
        index.for_each_cached_file(&mut |file| extending(&file.analysis));
        missing
            .into_iter()
            .filter_map(|r| {
                let alike = alike.get(&leaf(&r.target_name))?;
                // Installed though nothing landed it, or made by its `@ISA`.
                if alike.contains_key(&r.target_name) {
                    return None;
                }
                let near: Vec<String> = alike
                    .iter()
                    .filter(|(c, _)| nearly_same_name(&r.target_name, c, names))
                    .filter(|(c, extends)| **extends || declared(c))
                    .map(|(c, _)| c.clone())
                    .collect();
                (!near.is_empty()).then(|| MisspelledClass { span: r.span, name: r.target_name.clone(), near })
            })
            .collect()
    }

    /// D3/D4: each recorded guard whose outcome is constant given its
    /// subject's prior (pre-guard) type — redundant (always-true) or
    /// contradictory (always-false). Only fires on a *confident* prior type
    /// (a concrete class / rep / `Undef`); an absent or merely-Optional prior
    /// leaves the guard meaningful and is skipped (rule #10 — ask the type).
    /// Scoped to `isa`/`DOES` (class) and `defined`/`blessed` guards; rep
    /// `ref…eq` guards are the documented residual.
    pub fn guard_redundancies(
        &self,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<GuardRedundancy> {
        use crate::solver::value::questions::verdicts::Undefness;
        let mut out = Vec::new();
        let ctx = self.bag_context(module_index);
        for g in &self.guard_sites {
            // A guard on a statement that comes back decides nothing past it.
            if let Some(exit) = g.exit {
                let ends = crate::model::witnesses::query_expr_ends(
                    &self.witnesses,
                    &crate::model::witnesses::WitnessAttachment::Expr(exit),
                    Some(&ctx),
                );
                if ends.completes() {
                    continue;
                }
            }
            let Some(prior) = self
                .subject_value_top(&g.subject, crate::model::witnesses::ReadPoint::position(g.read_at), module_index)
                .filter(Top::is_known)
            else {
                continue;
            };
            // A method's own invocant is a guess until a caller says what
            // it passes: the sub may be called as a plain function
            // (`&$sorter($a, $b)`), and a subclass may answer any `isa`.
            if prior.is_invocant() {
                continue;
            }
            // (definitely satisfies the raw predicate, definitely contradicts it)
            let (satisfied, contradicted) = match &g.predicate {
                GuardPredicate::Defined => match prior.undefness() {
                    Undefness::Undef => (false, true),
                    Undefness::Defined => (true, false),
                    // The guard is doing its job.
                    Undefness::MayBeUndef | Undefness::MayBeMissing | Undefness::Unsaid => continue,
                },
                // Rep `ref…eq` guards (HASH/ARRAY/CODE) name no class — residual.
                GuardPredicate::IsType(tested, ClassTest::InstanceOf) => {
                    let Some(target) = tested.handed_on().class_name() else { continue };
                    match self.answer_to_isa(&prior, target, &ctx, module_index) {
                        IsA::Always => (true, false),
                        IsA::Never => (false, true),
                        IsA::Unsaid => continue,
                    }
                }
                GuardPredicate::IsType(tested, ClassTest::Exactly) => {
                    let Some(target) = tested.handed_on().class_name() else { continue };
                    if !prior.is_never_exactly(target, &ctx) {
                        continue;
                    }
                    (false, true)
                }
            };
            let always_true =
                (satisfied && g.asserts_when_true) || (contradicted && !g.asserts_when_true);
            let always_false =
                (satisfied && !g.asserts_when_true) || (contradicted && g.asserts_when_true);
            let verdict = if always_true {
                GuardVerdict::AlwaysTrue
            } else if always_false {
                GuardVerdict::AlwaysFalse
            } else {
                continue;
            };
            out.push(GuardRedundancy {
                span: g.span,
                verdict,
                subject: g.spelling.clone(),
                predicate: g.predicate.clone(),
                satisfied,
            });
        }
        out
    }

    /// What `value->isa($class)` answers, as far as the project tells. No is
    /// said only where nothing below its classes could make it yes.
    pub(super) fn answer_to_isa(
        &self,
        value: &Top,
        class: &str,
        order: &dyn super::TypeOrder,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> IsA {
        let classes = value.classes(&self.classes_in_reach(module_index));
        if self.answers_isa_itself(&classes, module_index) {
            return IsA::Unsaid;
        }
        match value.isa(class, order) {
            // Its own class may be one below, under both; a method's own
            // invocant may be of one nobody here wrote.
            IsA::Never if value.is_invocant() || self.one_below_isa(&classes, class, module_index) => IsA::Unsaid,
            said => said,
        }
    }

    /// Whether some known class below one of `classes` inherits from `class`.
    fn one_below_isa(&self, classes: &super::ReceiverClasses, class: &str, module_index: Option<&dyn CrossFileLookup>) -> bool {
        classes
            .anywhere()
            .any(|c| self.owned_accessor_family(c, module_index).iter().any(|below| self.class_isa(below, class, module_index)))
    }

    /// Whether one of `classes` has its own `isa` or `DOES`, so its parents
    /// don't say what the method answers.
    fn answers_isa_itself(&self, classes: &super::ReceiverClasses, module_index: Option<&dyn CrossFileLookup>) -> bool {
        classes.anywhere().any(|c| {
            crate::model::conventions::INSTANCE_TESTS
                .iter()
                .any(|m| self.resolve_method_in_ancestors(c, m, module_index).is_some_and(|found| !matches!(found, MethodResolution::Root { .. })))
        })
    }

    /// What the deref at `site` makes of its receiver ([`DerefVerdict`]):
    /// whether it is undef there, and which of its arms the use dies on.
    pub fn deref_verdict(&self, site: &DerefSite, module_index: Option<&dyn CrossFileLookup>) -> DerefVerdict {
        use crate::solver::value::questions::verdicts::Undefness;
        let undef = match site.receiver_ty.undefness() {
            _ if !site.dies_on_undef => None,
            Undefness::Undef => Some(UndefAtDeref::Is),
            Undefness::MayBeUndef => Some(UndefAtDeref::MayBe),
            Undefness::MayBeMissing => self.hoped_read(&site.subject, site.span.start).map(UndefAtDeref::Unproven),
            Undefness::Defined | Undefness::Unsaid => None,
        };
        // The top decides whether there is anything to say; the arms a
        // message names are read whole.
        use crate::model::witnesses::RefRep;
        let takes = match &site.form {
            _ if site.receiver_ty.is_never() => UseVerdict::NeverRuns,
            DerefForm::Method(name) => self.method_taken(site, name, module_index),
            DerefForm::HashKey => self.reference_taken(site, RefRep::Hash, module_index),
            DerefForm::ArrayIndex => self.reference_taken(site, RefRep::Array, module_index),
            DerefForm::Call => self.reference_taken(site, RefRep::Code, module_index),
        };
        DerefVerdict { undef, takes }
    }

    /// What the method call at `site` makes of its receiver. Most receivers
    /// are objects, which the top already says.
    fn method_taken(&self, site: &DerefSite, name: &str, module_index: Option<&dyn CrossFileLookup>) -> UseVerdict {
        let ty = &site.receiver_ty;
        let nothing_to_die_on = matches!(ty.takes(UsedAs::Method { every_class_has_it: &|| false }), Takes::Yes);
        if ty.receiver_is_open() || nothing_to_die_on {
            return UseVerdict::Takes;
        }
        let at = site.span.start;
        match self.hint_at(self.scope_at(at).unwrap_or(ScopeId(0)), at, LexicalHint::MethodsOnPlainValues) {
            true => UseVerdict::Takes,
            false => self.method_verdict(name, module_index, &|reads| self.place_type_reading(&site.subject, site.point, module_index, reads).map(Top::of)),
        }
    }

    /// What the deref at `site` makes of its receiver, used as a `rep`. A
    /// string names a package variable inside `no strict 'refs'`, so there it
    /// dies on nothing.
    fn reference_taken(&self, site: &DerefSite, rep: crate::model::witnesses::RefRep, module_index: Option<&dyn CrossFileLookup>) -> UseVerdict {
        use crate::model::witnesses::{UndefAtUse, UseNeeds};
        let scope = self.scope_at(site.span.start).unwrap_or(ScopeId(0));
        let strings = self.hint_at(scope, site.span.start, LexicalHint::SymbolicRefs);
        let used = UsedAs::Reference(UseNeeds { rep, strings, undef: UndefAtUse::Vivifies, objects: true });
        match site.receiver_ty.where_it_dies(used) {
            top @ (UseVerdict::Dies(_) | UseVerdict::MayDie(_)) => {
                self.place_type_whole(&site.subject, site.point, module_index).map_or(top, |whole| whole.where_it_dies(used))
            }
            v @ (UseVerdict::Takes | UseVerdict::NeverRuns) => v,
        }
    }

    /// Gated dispatch candidates in THIS file whose receiver couldn't be
    /// typed (`ReceiverUntyped`) — the genuine typing gaps the opt-in
    /// `unresolved-dispatch` diagnostic surfaces. `DoesNotApply` is a settled
    /// negative and never appears here.
    pub fn untyped_dispatches(
        &self,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<UntypedDispatch> {
        crate::util::ghost_stats::count_by("rows.dispatches", self.provisional_dispatches.len() as u64);
        let mut out = Vec::new();
        for gated in &self.provisional_dispatches {
            if let GateResult::ReceiverUntyped =
                self.resolve_dispatch_candidate(gated, module_index)
            {
                out.push(UntypedDispatch {
                    call_span: gated.call_span(),
                    dispatcher: gated.dispatcher().to_string(),
                    gate: gated.gate().to_string(),
                });
            }
        }
        out
    }


    /// Rebuild the indices affected by enrichment (the ref
    /// name/target lookups, HashKeyAccess linkage).
    ///
    /// Enrichment re-owns HashKeyAccess refs (dropping their stale
    /// HashKeyDef links) and gated emissions can mint symbols. This
    /// method re-runs the same `(target_name, owner)` linker that
    /// `build_indices` uses, so the ref→target index stays accurate after a
    /// cross-file hash-key binding resolves.
    fn rebuild_enrichment_indices(&mut self) {
        self.link_hash_key_defs();

        self.refs.rebuild_indices(&self.pack.names);
    }


}
