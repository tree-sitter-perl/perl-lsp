//! Post-passes and the worklist fold: `fold_to_fixed_point`, chain-typing
//! reducer passes, return-type seeding/writeback, bag query wrappers.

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
                        SymbolDetail::Variable { sigil, decl_kind, initializer: crate::model::file_analysis::Initializer::Opaque },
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

    /// The post-walk **ChainTypingReducer**: reads assignments off the
    /// syntax tree and receivers off each call's site, in two modes — `PreFold`
    /// (assignments + return arms feed the next `resolve_return_types`)
    /// and `PostFold` (invocants are query-time outputs, so they need
    /// every sub return type resolved first). The worklist driver
    /// (`fold_to_fixed_point`) calls `PreFold` each iteration and
    /// `PostFold` once after the lattice settles. Assignment + invocant
    /// typing run through `resolve_invocant_class_tree`; return arms
    /// feed the fold via `return_infos`.
    ///
    /// Idempotent across calls — assignments skip if a TC already
    /// exists, return arms only upgrade `None → Some`, invocants skip
    /// if `invocant_class` is already pinned. Running the reducer twice
    /// in `PostFold` mode types strictly the same set as one call.
    pub(super) fn run_chain_typing_reducer(
        &mut self,
        sites: &CallSites<'a>,
        mode: ChainPassMode,
    ) {
        match mode {
            ChainPassMode::PreFold => {
                crate::util::ghost_stats::timed("chain::assignments", || {
                    self.apply_chain_typing_assignments()
                });
                // Refresh `invocant_class` each iteration too.
                // Variable invocants whose TC just landed in the
                // worklist's previous iteration become resolvable
                // here — earlier this only ran in PostFold, which
                // meant the bag's `method_call_return` edges
                // (re-emitted from filled invocant_class) couldn't
                // see them until the loop already terminated.
                // `apply_chain_typing_invocants` is idempotent (skips
                // refs whose class is already pinned).
                crate::util::ghost_stats::timed("chain::invocants", || {
                    self.apply_chain_typing_invocants(sites)
                });
            }
            ChainPassMode::PostFold => {
                self.apply_chain_typing_invocants(sites);
            }
        }
    }

    /// Sub/Method symbols by name, for the fold's seed pass. `symbols` is
    /// stable across the fold, so this runs once.
    pub(super) fn build_method_sym_by_name(&self) -> std::collections::HashMap<String, Vec<usize>> {
        let mut sym_by_name: std::collections::HashMap<String, Vec<usize>> =
            std::collections::HashMap::new();
        for (i, s) in self.symbols.iter().enumerate() {
            if matches!(s.kind, SymKind::Sub | SymKind::Method) {
                sym_by_name.entry(s.name.clone()).or_default().push(i);
            }
        }
        sym_by_name
    }

    /// Fixed-point loop driving chain typing + reducer dispatch. Each
    /// iteration runs `ChainPassMode::PreFold` (assignment typing +
    /// return-arm refresh) followed by `resolve_return_types` (the
    /// reducer-dispatch driver); when the snapshot of Sub/Method return
    /// types and the bag length stops moving, the lattice has settled
    /// and the loop exits.
    ///
    /// The two re-emittable passes inside `resolve_return_types`
    /// (arity-return witnesses, call-binding propagator) are
    /// **clear-and-emit**: they drop their prior outputs at the start
    /// of every call so the bag stays canonical regardless of how many
    /// iterations the loop runs. Chain typing's bag-existence check
    /// keeps it idempotent on the same assignment span. The result:
    /// each fact lands in the bag exactly once at the end of the loop,
    /// no matter how deep the chain is.
    ///
    /// `MAX_FOLD_ITERATIONS` is the all-builds safety net: the lattice
    /// argument (witnesses are monotonically appended; reduced answers
    /// refine within a finite enum) guarantees termination, but a
    /// dependency-tracking bug could let the snapshot oscillate. The
    /// `debug_assert!` fires in dev so the regression is caught
    /// immediately; in release we log and break to keep the LSP
    /// responsive instead of spinning forever.
    ///
    /// `ChainPassMode::PostFold` (invocant-class refresh on
    /// `MethodCall` refs) runs once after the loop terminates, since
    /// invocant typing is a query-time write that doesn't feed back
    /// into the bag — a single pass against the now-final symbol
    /// table is sufficient.
    pub(super) fn fold_to_fixed_point(&mut self, sites: &CallSites<'a>) {
        use crate::model::witnesses::ReducerRegistry;
        const MAX_FOLD_ITERATIONS: usize = 64;
        let method_sym_by_name = self.build_method_sym_by_name();
        // One registry for the entire fold — stateless/immutable, so sharing
        // across snapshot queries and seed pass is safe.
        let reg = ReducerRegistry::with_defaults();
        let mut iters = 0usize;
        self.bag.track_content();
        let mut prev = self.fold_state_snapshot(&reg);
        loop {
            iters += 1;
            debug_assert!(
                iters < MAX_FOLD_ITERATIONS,
                "type-inference fold did not converge in {iters} iterations — \
                 lattice argument or dependency tracking is broken"
            );
            if iters >= MAX_FOLD_ITERATIONS {
                // Name the input: at corpus scale an un-located bail is
                // unactionable. The bulk indexers set the thread's current
                // file; other build sites (open docs) leave it unset.
                let whom = crate::util::timings::current_file()
                    .map(|f| format!(" in {f}"))
                    .unwrap_or_default();
                eprintln!(
                    "perl-lsp: type-inference fold exceeded {MAX_FOLD_ITERATIONS} iterations{whom}; \
                     bailing out to keep the LSP responsive"
                );
                break;
            }
            {
                let _t = crate::util::ghost_stats::ScopedNs::start("fold::chain_pre");
                self.run_chain_typing_reducer(sites, ChainPassMode::PreFold);
            }
            self.resolve_return_types(&reg, &method_sym_by_name);
            // Mutation extension: fold key writes into variable shapes
            // (re-emittable, clear-and-emit). After the return-type
            // passes so call-binding-propagated shapes are visible.
            {
                let _t = crate::util::ghost_stats::ScopedNs::start("fold::mutation_ext");
                let bindings: Vec<_> = self
                    .key_writes
                    .iter()
                    .map(|w| self.binding_of(&w.var_text, w.span.start, w.scope))
                    .collect();
                let ctx = crate::model::witnesses::BagContext {
                    scopes: &self.scopes,
                    symbols: &self.symbols,
                    package_framework: &self.package_framework,
                    module_index: None,
                    package_parents: &self.package_parents,
                    app_surface_consumers: &self.app_surface_consumers,
                    lattice: crate::model::conventions::lattice_for(crate::model::conventions::PERL_LANGUAGE),

                    member_spaces: crate::model::conventions::member_spaces_for(crate::model::conventions::PERL_LANGUAGE),
                };
                crate::model::witnesses::emit_mutation_extension_witnesses(
                    &mut self.bag,
                    &ctx,
                    &self.key_writes,
                    true,
                    &bindings,
                );
            }
            let cur = crate::util::ghost_stats::timed("fold::snapshot", || {
                self.fold_state_snapshot(&reg)
            });
            if cur == prev {
                break;
            }
            prev = cur;
        }
        self.bag.untrack_content();
        {
            let _t = crate::util::ghost_stats::ScopedNs::start("fold::chain_post");
            self.run_chain_typing_reducer(sites, ChainPassMode::PostFold);
        }
        // Totals, not a line per file: at corpus scale the per-file form is
        // 138k unreadable lines, and the average is what says whether the
        // lattice is settling. `build::fold_to_fixed_point`'s sample count is
        // the divisor.
        crate::util::ghost_stats::count_by("build.fold_iterations", iters as u64);
        crate::util::ghost_stats::count_by("build.fold_bag_len", self.bag.len() as u64);
    }

    /// Snapshot of the answers the worklist driver tracks for fixed
    /// point detection: every Sub/Method's return type + the bag's
    /// content. Two consecutive iterations producing the same snapshot
    /// means no fold pass changed any sub's answer or any witness — the
    /// lattice has settled.
    ///
    /// Content, not length: a clear-and-emit pass (call-binding, mutation
    /// extension, …) re-pushes its witnesses every iteration, so it can
    /// swap a closed shape for an open one at the same count, and a pass
    /// that ran earlier in the iteration read the old one.
    pub(super) fn fold_state_snapshot(
        &self,
        reg: &crate::model::witnesses::ReducerRegistry,
    ) -> (Vec<(SymbolId, Option<InferredType>)>, u64, usize) {
        use crate::model::witnesses::{
            FrameworkFact, ReducedValue, ReducerQuery, WitnessAttachment,
        };
        let ctx = self.bag_context();
        let mut answers: Vec<(SymbolId, Option<InferredType>)> = self
            .symbols
            .iter()
            .filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method))
            .map(|s| {
                let att = WitnessAttachment::Symbol(s.id);
                let q = ReducerQuery {
                    attachment: &att,
                    point: None,
                    framework: FrameworkFact::Plain,
                    arity_hint: None,
                    receiver: None,
                    args: Default::default(),
                    context: Some(&ctx),
                };
                let resolved = match reg.query(&self.bag, &q) {
                    ReducedValue::Type(t) => Some(t),
                    ReducedValue::FactMap(_) | ReducedValue::Effects(_) | ReducedValue::None => None,
                };
                // Marks are a value's, not a sub's return contract: the
                // snapshot compares bases so a branded implicit return
                // doesn't oscillate against the brandless writeback push.
                (s.id, resolved.map(InferredType::into_unbranded))
            })
            .collect();
        answers.sort_by_key(|(id, _)| id.0);
        // Count entries in the build-time invocant cache so
        // progressive chain-typing inside the loop registers as
        // movement — without this, an iteration that only newly
        // fills the invocant cache (driving the next iteration's
        // `emit_method_call_return_edges` to publish a new edge)
        // would produce the same answers/bag snapshot and the loop
        // would terminate prematurely.
        let invocant_filled = self.method_call_invocant.len();
        (answers, self.bag.content_fingerprint(), invocant_filled)
    }

    /// Symbolically execute the rhs of every `my $X = <expr>` and
    /// push the resulting class type into the bag. ONE recursive typer
    /// (`resolve_invocant_class_tree`) handles every expression shape
    /// it knows — scalar lookup, method-call chain, bareword, shift
    /// idiom, function call. No "is it a chain" branch. Whatever the
    /// rhs is, the typer descends.
    ///
    /// Idempotent: skips an assignment if a Variable witness for `$X`
    /// already exists at the assignment's start point. Walk-time
    /// inference covers literals/constructors via the existing path;
    /// this pass fills in anything that was unresolvable at walk time
    /// (specifically chains whose links' return types only became
    /// known after the first `resolve_return_types`).
    ///
    /// Provenance: each pushed witness carries
    /// `WitnessSource::Builder("type_constraint")` (via
    /// `push_type_constraint`) so a future debug dump can answer "why
    /// does $X have this type?" without re-running the typer.
    ///
    /// Reads the main tree's assignments off its kind column.
    ///
    /// The recursive typer (`resolve_invocant_class_tree`) uses
    /// `self.current_package` for the `$self` / `shift` / `$_[0]`
    /// fallback. After the live walk, `current_package` is stale
    /// (= last package opened in the file). To make the typer
    /// package-correct at every assignment site, we query
    /// `namespace_ranges` for the package at the assignment's
    /// position and override `current_package` for the call.
    ///
    /// Why `namespace_ranges` and not "track package_statement
    /// nodes": `package X;` is a SIBLING of the subs that follow
    /// it in the AST, not a parent — its scope extends forward
    /// through siblings until the next `package`. Walking the
    /// AST and saving/restoring on package_statement entry/exit
    /// doesn't model that. `namespace_ranges` is the flat record
    /// populated at walk time and trimmed by successor decls;
    /// a point-query gives the right answer at any byte.
    pub(super) fn apply_chain_typing_assignments(&mut self) {
        let assignments: Vec<Node<'a>> =
            self.syntax.file_nodes_of_kind(&[Kind::AssignmentExpression]).into_iter().map(|n| n.ts()).collect();
        let mut to_push: Vec<(String, ScopeId, Span, InferredType)> = Vec::new();
        crate::util::ghost_stats::count_by("chain.assignment_nodes", assignments.len() as u64);
        // Snapshot of the bag's typed-Variable witnesses, keyed by
        // (name, span.start) — the idempotency checks below ask exactly this
        // question per assignment, and a full-bag scan per assignment is
        // O(assignments * bag) (6+ s of a 46k-line file's fold). Safe as a
        // snapshot: the RHS typer takes `&self`, and this pass's own pushes
        // land only after the loop, so the bag cannot change mid-loop.
        let mut typed_at: std::collections::HashMap<(crate::model::file_analysis::Binding, Point), Vec<usize>> =
            std::collections::HashMap::new();
        {
            let _t = crate::util::ghost_stats::ScopedNs::start("chain::already_index");
            for (i, w) in self.bag.all().iter().enumerate() {
                if let (Some(binding), crate::model::witnesses::WitnessPayload::InferredType(_)) =
                    (w.attachment.variable_binding(), &w.payload)
                {
                    typed_at
                        .entry((binding.clone(), w.span.start))
                        .or_default()
                        .push(i);
                }
            }
        }
        for &node in &assignments {
            let (Some(left), Some(right)) = (
                node.field(Field::Left),
                node.field(Field::Right),
            ) else { continue };
            let span = node_to_span(node);
            // Where the write lands; the typed witness and the idempotency
            // probe both key on it, like the walk's own TC.
            let at = crate::cst::assignment_write_point(node);
            let write_span = Span { start: at, end: span.end };

            // List-context row extraction: `my ($a, $b, ...) = $rs->search(
            // ...)` / `= $rs->all` — a resultset evaluated in LIST context
            // yields ROWS, so each scalar binds a row (not the resultset).
            // Runs BEFORE `get_var_text_from_lhs` (which returns None for a
            // paren-list decl, so these sites got no typing at all before).
            // The row moniker resolves to the FQ class at query time exactly
            // like the `->first`/`->create` scalar case.
            let list_scalars = self.paren_list_scalars(left);
            if !list_scalars.is_empty() {
                let saved = self.current_package.clone();
                self.current_package = self.package_at_pos(span.start).map(|s| s.to_string());
                let rhs = self.invocant_type_at_node(right);
                // The row class the list binds to: the RHS is either the
                // resultset itself (fluent `->search` / a bare `$rs`) or a
                // row-list verb (`->all`/`->populate`) whose INVOCANT is the
                // resultset — both yield rows of that resultset's row class.
                // (Row-list verbs are DBIC's; this small set lives here with
                // `extract_resultset_parametric` until the DBIC plugin owns
                // the parametric semantics.)
                let row_from = |t: &Option<InferredType>| match t {
                    Some(InferredType::Parametric(
                        crate::model::file_analysis::ParametricType::ResultSet { row, .. },
                    )) => Some(row.row_type()),
                    _ => None,
                };
                let row = row_from(&rhs).or_else(|| {
                    if !right.is(Kind::MethodCallExpression) {
                        return None;
                    }
                    let m = right
                        .field(Field::Method)
                        .and_then(|m| m.utf8_text(self.source).ok())?;
                    if m != "all" && m != "populate" {
                        return None;
                    }
                    let inv_ty = right
                        .field(Field::Invocant)
                        .and_then(|inv| self.invocant_type_at_node(inv));
                    row_from(&inv_ty)
                });
                self.current_package = saved;
                if let Some(row_ty) = row {
                    let sid = self.innermost_scope_id_at(span.start);
                    for name in list_scalars {
                        let already = typed_at
                            .get(&(self.binding_of(&name, at, sid).0, at))
                            .is_some_and(|idxs| {
                                idxs.iter().any(|&i| {
                                    let crate::model::witnesses::WitnessPayload::InferredType(t) =
                                        &self.bag.all()[i].payload
                                    else {
                                        return false;
                                    };
                                    t.subsumes_narrowing(&row_ty)
                                })
                            });
                        if !already {
                            to_push.push((name, sid, write_span, row_ty.clone()));
                        }
                    }
                    continue;
                }
            }

            // A rebind's value is its flow edge, plain or compound, and
            // where paths rejoin `assemble_joins` says what it holds.
        }

        for (variable, scope, constraint_span, ty) in to_push {
            self.push_type_constraint(TypeConstraint {
                variable,
                scope,
                constraint_span,
                inferred_type: ty,
            });
        }
    }

    /// Re-resolve `invocant_class` on every MethodCall ref using the
    /// tree + the now-final symbol table (return types have been
    /// filled in by the second `resolve_return_types`). This catches
    /// function-call chains like `get_foo()->bar()` where the
    /// invocant's class can only be pinned after `get_foo`'s
    /// return_type is known.
    ///
    /// Reads each ref's receiver off its call site. Refs whose class was
    /// already pinned during the walk keep their value.
    pub(super) fn apply_chain_typing_invocants(&mut self, sites: &CallSites<'a>) {
        // Ref order, so resolution runs in the order the refs were minted.
        let mut pending: Vec<(usize, Node<'a>)> = sites
            .all()
            .iter()
            .filter(|s| !self.method_call_invocant.contains_key(&s.ref_idx))
            .filter_map(|s| Some((s.ref_idx, s.invocant?)))
            .collect();
        pending.sort_unstable_by_key(|&(i, _)| i);
        crate::util::ghost_stats::count_by("chain.invocants_pending", pending.len() as u64);
        let _t = crate::util::ghost_stats::ScopedNs::start("chain::invoc_resolve");
        for (i, node) in pending {
            if let Some(class) = self.resolve_invocant_class_tree(node) {
                self.method_call_invocant.insert(i, class);
            }
        }
    }

    /// Post-walk: emit even-position stringy args of every resolved
    /// `MethodCall` ref as `HashKeyAccess` refs owned by
    /// `Sub{invocant_class, method_name}`. Pairs with the
    /// `HashKeyDef` symbols that `has` / `bless { … }` synthesize on
    /// the callee side; without these refs, `ref_at` on a constructor
    /// arg only finds the broad `MethodCall` ref and rename clobbers
    /// the wrong token.
    ///
    /// Runs post-PostFold so `invocant_class` is already filled
    /// against the canonical bag — moves the keys-emission gating
    /// off the walk-time `invocant_class.is_some()` shortcut that
    /// previously forced syntactic walk-time class resolution to
    /// keep working.
    pub(super) fn emit_method_call_arg_keys(&mut self, sites: &CallSites<'a>) {
        // Snapshot first so we can `&mut self` the emit loop below.
        // `parametric` = true → Parametric receiver, the type is
        // the gate (cross-file producer's HashKeyDef isn't visible
        // here; the Parametric witness already pinned the class).
        // false → strict has_hash_key_def gating (prevents
        // `Foo::bar(name=>1)` from latching onto `Sub{Foo,new}`
        // keys when `name` isn't actually a `bar` arg).
        // Three paths for hash-key arg owner:
        //
        //  * **Parametric receiver claims the method.** Ask the
        //    flavor: `p.method_arg_owner(method)`. `Some` means
        //    "I claim — emit unconditionally with this owner;
        //    the type IS the gate." Cross-file producer's
        //    HashKeyDef may not be visible at consumer build;
        //    the type already pinned the class.
        //  * **Non-Parametric receiver, locally typed.** Fall
        //    through to the method's named input (`Input`) with `has_hash_key_def` strict-eq gating —
        //    prevents `Foo::bar(name=>1)` from latching onto
        //    `Sub{Foo,new}` keys.
        //  * **Chain receiver, type unresolvable at build.**
        //    Build doesn't have `module_index` access, so a
        //    chain hop whose link-type lives in another file
        //    (helper-style: `$c->sner_r->search({...})`) returns
        //    None at this point. Emit `HashKeyAccess` refs
        //    bound to their call (`CallArgKey`); the owner is
        //    decided from that call once the receiver type is
        //    resolvable (`docs/adr/query-delayed-facts.md`).
        enum Path<'a> {
            Claimed(HashKeyOwner, Node<'a>),
            Strict(HashKeyOwner, Node<'a>),
            StrictOrDefer(HashKeyOwner, RefIdx, Node<'a>),
            Deferred(RefIdx, Node<'a>),
            ColumnKeyed(HashKeyOwner, RefIdx, Node<'a>),
        }
        // Plugin-declared verbs whose first hashref arg is column-keyed (owned
        // so it doesn't borrow `self` across the `&mut self` emit loop below).
        let column_keyed: std::collections::HashSet<String> =
            self.plugins.column_keyed_verbs().map(|s| s.to_string()).collect();
        let mut pending: Vec<Path<'a>> = Vec::new();
        // Ref order, so the keys this emits keep the order of their calls' refs.
        let mut by_ref: Vec<&CallSite<'a>> = sites.all().iter().collect();
        by_ref.sort_unstable_by_key(|s| s.ref_idx);
        for site in by_ref {
            let i = site.ref_idx;
            let r = &self.refs[i];
            if !matches!(r.kind, RefKind::MethodCall { invocant_span: Some(_), .. }) {
                continue;
            }
            let Some(args) = site.args else { continue };
            let invocant_node = site.invocant;
            let inv_ty = invocant_node.and_then(|n| self.invocant_type_at_node(n));
            if let Some(claimed) = inv_ty
                .as_ref()
                .and_then(|ty| ty.as_parametric())
                .and_then(|p| p.method_arg_owner(&r.target_name))
            {
                pending.push(Path::Claimed(claimed, args));
                continue;
            }
            if let Some(cls) = self.method_call_invocant.get(&i) {
                // Definitions only — a `use Point` import symbol
                // (SymKind::Module) does not make the class local.
                let local_class = self.symbols.iter().any(|s| {
                    matches!(s.kind, SymKind::Package | SymKind::Class) && s.name == *cls
                });
                // A column-keyed verb (`search`/`create`/…) on a locally-defined
                // class: link the first hashref's column keys to the class's
                // columns. Cross-file (class elsewhere) stays `StrictOrDefer` —
                // the deferred owner mints the column owner at query time.
                let owner = HashKeyOwner::named_input(Some(cls.clone()), r.target_name.clone());
                // A class that defines its OWN `sub <verb>` has overridden DBIC's
                // verb — the call dispatches to the user's method, whose hash arg
                // is not column-keyed — so don't column-key it (fall to Strict).
                let user_shadows_verb = self.symbols.iter().any(|s| {
                    matches!(s.kind, SymKind::Sub | SymKind::Method)
                        && s.name == r.target_name
                        && s.package.as_deref() == Some(cls.as_str())
                });
                if local_class && !user_shadows_verb && column_keyed.contains(&r.target_name) {
                    pending.push(Path::ColumnKeyed(owner, RefIdx(i as u32), args));
                    continue;
                }
                pending.push(if self.declares_input(&owner) || self.framework_read.contains(&args.id()) {
                    Path::Strict(owner, args)
                } else {
                    // The callable is declared elsewhere (another file, or
                    // inherited) — a local def miss can't veto; defer the
                    // gate to query time.
                    Path::StrictOrDefer(owner, RefIdx(i as u32), args)
                });
                continue;
            }
            // Receiver type unresolvable at build. Only defer for
            // chain receivers — bareword/variable receivers that
            // didn't type are likely user-error or untyped code,
            // not cross-file. Chain receivers (invocant is a
            // method-call expression) are exactly the case
            // post-enrichment can fix.
            let is_chain_receiver = invocant_node
                .map(|n| n.is(Kind::MethodCallExpression))
                .unwrap_or(false);
            if is_chain_receiver {
                pending.push(Path::Deferred(RefIdx(i as u32), args));
            }
        }
        // A method call's receiver fills the first parameter (`$_[0]`).
        let member = Some(crate::model::conventions::PERL_SPELLINGS.receiver);
        for path in pending {
            match path {
                Path::Claimed(owner, args) => {
                    self.emit_call_arg_key_accesses(args, Gate::Open(owner), member);
                }
                Path::Strict(owner, args) => {
                    self.emit_call_arg_key_accesses(args, Gate::Strict(owner), member);
                }
                Path::StrictOrDefer(owner, call, args) => {
                    self.emit_call_arg_key_accesses(args, Gate::StrictOrDefer(owner, call), member);
                }
                Path::Deferred(call, args) => {
                    self.emit_call_arg_key_accesses(args, Gate::Deferred(call), member);
                }
                Path::ColumnKeyed(owner, call, args) => {
                    self.emit_call_arg_key_accesses(args, Gate::ColumnKeyed(owner, call), member);
                }
            }
        }
    }

    /// Emit a `HashKeyAccess` ref for a hash-key access applied to a
    /// method-call result whose return type is known
    /// (`$obj->get_config->{host}`). Mirrors `resolve_hash_owner_from_tree`'s
    /// query-time logic at build time so the stored ref carries a
    /// resolvable owner (cross-file `refs_to` + the O(1) linked-symbol
    /// link both consult the stored owner, not the tree fallback):
    ///   - method returns a Sub-keyed hash (`return { host => … }`) →
    ///     `Sub{package, method}` owner, matching the implicit-return
    ///     HashKeyDefs.
    ///   - method returns a class instance → `Class(C)` via
    ///     `hash_key_class()` (Parametric row-class or dispatch class).
    /// Honest about ignorance: a chain whose return type doesn't resolve
    /// to either emits nothing, so a should-miss stays a miss rather
    /// than a wrong-owner latch.
    ///
    /// Post-fold owner upgrade for variable derefs: `$row->{name}` where
    /// `$row`'s class only settled during the worklist fold (RowOf
    /// projections, chain assignments). `resolve_hash_key_owners` ran
    /// pre-fold and could only stamp the lexical `Variable` owner; this
    /// re-asks the canonical bag and promotes to `Class(C)` when the
    /// variable's type yields a class. Untyped variables keep their
    /// lexical grouping — plain `%config` hashes are untouched.
    pub(super) fn upgrade_variable_hash_key_owners(&mut self) {
        let mut upgrades: Vec<(usize, HashKeyOwner)> = Vec::new();
        for (i, r) in self.refs.iter().enumerate() {
            let RefKind::HashKeyAccess { ref var_text, .. } = r.kind else {
                continue;
            };
            if !matches!(r.hash_key_owner(), Some(HashKeyOwner::Variable { .. })) {
                continue;
            }
            if !var_text.starts_with('$') {
                continue;
            }
            let Some(t) = self.bag_query_variable(var_text, r.scope, r.read_point()) else {
                continue;
            };
            // The key-access projection, as this pass's contract says:
            // a row's class for a DBIC row, the dispatch class otherwise.
            let Some(class) = t.hash_key_class() else { continue };
            upgrades.push((i, HashKeyOwner::Class(class.to_string())));
        }
        for (i, o) in upgrades {
            self.refs[i].bind_hash_key_owner(o);
        }
    }

    /// Runs post-fold (after `emit_method_call_arg_keys`) so
    /// `invocant_type_at_node` answers against the canonical bag.
    pub(super) fn emit_chained_hash_key_refs(&mut self) {
        // The chained shape only: a plain `$var->{key}` is the walk's.
        let chained: Vec<Node<'a>> = self
            .syntax
            .file_nodes_of_kind(&[Kind::HashElementExpression])
            .into_iter()
            .map(|n| n.ts())
            .filter(|n| crate::cst::nth_element(*n, 0).is_some_and(|c| c.is(Kind::MethodCallExpression)))
            .collect();
        // Snapshot resolved (key_span, key_text, access, owner, order) first
        // so the emit loop can `&mut self`.
        let mut pending: Vec<(Span, String, AccessKind, HashKeyOwner, Option<Box<Span>>)> = Vec::new();
        for &node in &chained {
            let Some(container) = node.named_child(0) else { continue };
            let Some(key_node) = node.field(Field::Key) else { continue };
            let Some((key_text, is_dynamic)) = self.extract_key_text(key_node) else { continue };
            if is_dynamic { continue; }

            // First the Sub-keyed-return path: the called method's
            // implicit/explicit `return { k => … }` registers its keys
            // under `Sub{package, method}`. If such a def exists for our
            // key name, that's the precise owner. This case has no class
            // identity (the value is a plain HashRef), so it must be
            // tried before the `hash_key_class()` fallback.
            let method_name = container
                .field(Field::Method)
                .and_then(|n| n.utf8_text(self.source).ok())
                .map(|s| s.to_string());
            let sub_owner = method_name.as_ref().and_then(|name| {
                let mut candidates: Vec<HashKeyOwner> = self
                    .symbols
                    .iter()
                    .filter(|s| {
                        matches!(s.kind, SymKind::Sub | SymKind::Method) && &s.name == name
                    })
                    .map(|s| HashKeyOwner::Sub {
                        package: s.package.clone(),
                        name: name.clone(),
                    })
                    .collect();
                // Imported synthetic defs carry a None package.
                candidates.push(HashKeyOwner::Sub { package: None, name: name.clone() });
                candidates
                    .into_iter()
                    .find(|owner| self.has_hash_key_def(&key_text, owner))
            });

            let owner = match sub_owner {
                Some(o) => o,
                None => {
                    // Class-instance return: project to the hash-key
                    // class (Parametric row-class else dispatch class).
                    let Some(class) = self
                        .invocant_type_at_node(container)
                        .and_then(|ty| ty.hash_key_class().map(|s| s.to_string()))
                    else {
                        continue;
                    };
                    HashKeyOwner::Class(class)
                }
            };
            pending.push((
                node_to_span(key_node),
                key_text,
                self.determine_access(node),
                owner,
                self.evaluated_before(key_node),
            ));
        }
        for (span, key_text, access, owner, evaluated_before) in pending {
            self.refs.push(Ref {
                kind: RefKind::HashKeyAccess {
                    var_text: String::new(),
                    dies_on_undef: false,
                },
                span,
                scope: self.scope_at_point(span.start),
                target_name: key_text,
                access,
                binding: Some(crate::model::file_analysis::RefBinding::HashKey {
                    owner,
                    sym: None,
                }),
                folded_from: None,
                arg_count: None,
                evaluated_before,
            });
        }
    }


    /// The tiny reducer-dispatch driver. Each step is a named helper
    /// below. The call-binding propagator and hash-key-owner fixup are
    /// post-fold sync passes — conceptually "not reducers" and stay
    /// procedural,
    /// but factored out as named methods. The reducer registry
    /// (`PluginOverrideReducer`, `ReturnExprReducer`,
    /// `MemberReturnsReducer`, `SubReturnReducer`) lives in
    /// `witnesses.rs` and folds the bag at query time.
    pub(super) fn resolve_return_types(
        &mut self,
        reg: &crate::model::witnesses::ReducerRegistry,
        method_sym_by_name: &std::collections::HashMap<String, Vec<usize>>,
    ) {
        use crate::util::ghost_stats::timed;
        timed("fold::arity", || self.emit_arity_return_witnesses());
        timed("fold::mc_edges", || self.emit_method_call_return_edges());
        timed("fold::tag_narrowing", || self.emit_tag_narrowing_witnesses());
        let (return_types, return_provenance) =
            timed("fold::seed", || self.seed_return_types_from_bag(reg, method_sym_by_name));
        timed("fold::writeback", || self.write_back_sub_return_types(&return_provenance));
        timed("fold::call_binding", || self.propagate_call_bindings_to_constraints(&return_types));
    }

    /// Re-emittable: every `MethodCall` ref's value is published as
    /// `Expression(refidx) → Invoke{..}` — the method on the receiver's
    /// full type, at the call's own args.
    ///
    /// Clear-and-emit on tag `method_call_return` so repeat calls
    /// inside the worklist driver stay idempotent.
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
            // The call's value is its `Invoke`: the method looked up from the
            // receiver's class (or the token's explicit start), with the
            // receiver's full type substituted. A plugin-emitted ref has no
            // walked invocant; its declared class is the lookup and receiver.
            use crate::model::conventions::MethodToken;
            use crate::model::witnesses::{Callee, Lookup};
            let token = MethodToken::parse(&r.target_name);
            let walked = self.method_call_args.get(&i);
            let lookup = match token {
                MethodToken::Super(_) => {
                    let Some(writer) = self.package_at_pos(r.span.start) else { continue };
                    Lookup::Super { writer: writer.to_string() }
                }
                MethodToken::Bare(_) if walked.is_some() => Lookup::Receiver,
                MethodToken::Bare(_) => {
                    let Some(class) = self.method_call_invocant.get(&i) else { continue };
                    Lookup::Named(class.clone())
                }
                t => match t.literal_package() {
                    Some(p) => Lookup::Named(p.to_string()),
                    None => continue,
                },
            };
            let receiver = match (&r.kind, walked) {
                (RefKind::MethodCall { invocant_span: Some(sp), .. }, Some(_)) => {
                    Some(WitnessAttachment::Expr(*sp))
                }
                _ => None,
            };
            edges.push(Witness {
                attachment: WitnessAttachment::Expression(crate::model::witnesses::RefIdx(i as u32)),
                source: WitnessSource::Builder("method_call_return".into()),
                payload: WitnessPayload::Invoke {
                    callee: Callee::Method {
                        name: token.name().to_string(),
                        lookup,
                        constructs: crate::model::conventions::is_constructor_name(token.name()),
                    },
                    receiver,
                    args: walked.cloned(),
                },
                span: r.span,
            });
        }
        for w in edges {
            self.push_witness(w);
        }
    }

    /// Single-attachment registry query for `Expr(span)`. Used by
    /// `emit_arity_return_witnesses` (per-RI) and the implicit-last-
    /// expression fallback in `seed_return_types_from_bag`. Threads the
    /// file's scope topology + per-package framework as a `BagContext`
    /// so Edge chases through `Variable{...}` use scope-chain +
    /// framework-aware semantics.
    pub(super) fn bag_query_expr_span(&self, span: Span) -> Option<InferredType> {
        self.bag_query_attachment(&crate::model::witnesses::WitnessAttachment::Expr(span))
    }

    /// Generic registry query against any attachment shape.
    /// `bag_query_expr_span` is a thin wrapper for the common
    /// `Expr(span)` case; the coderef-call arm of
    /// `invocant_type_at_node` uses this to chase a CodeRef's
    /// `return_edge` (which can be `Expr(body_last)` for anon
    /// literals or `Member{owner, name}` for `\&foo`).
    pub(super) fn bag_query_attachment(
        &self,
        att: &crate::model::witnesses::WitnessAttachment,
    ) -> Option<InferredType> {
        self.bag_query_attachment_with(att, None, None)
    }

    /// Same chase as `bag_query_attachment`, but threads
    /// `arity_hint` and `receiver` into the registry query so
    /// `ReturnExprReducer` (UnionOnArgs branches, Receiver
    /// substitution, Operator(RowOf, Receiver) projections) can
    /// answer with the right arm. Used by the chain typer's
    /// coderef-call / dynamic-method-call arms where the call
    /// site contributes both pieces of context.
    pub(super) fn bag_query_attachment_with(
        &self,
        att: &crate::model::witnesses::WitnessAttachment,
        arity_hint: Option<u32>,
        receiver: Option<InferredType>,
    ) -> Option<InferredType> {
        use crate::model::witnesses::{
            FrameworkFact, ReducedValue, ReducerQuery, ReducerRegistry,
        };
        let reg = ReducerRegistry::with_defaults();
        let ctx = self.bag_context();
        let q = ReducerQuery {
            attachment: att,
            point: None,
            framework: FrameworkFact::Plain,
            arity_hint,
            receiver,
            args: Default::default(),
            context: Some(&ctx),
        };
        match reg.query(&self.bag, &q) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::FactMap(_) | ReducedValue::Effects(_) | ReducedValue::None => None,
        }
    }

    /// Bag-routed lookup for a variable's type at a point. Walks the
    /// scope chain via `query_variable_type` (FrameworkAwareTypeFold,
    /// branch-arm fold, etc. all apply). Used by the post-walk chain
    /// typer once the bag is fully populated by `populate_witness_bag`.
    /// The registry-query context at build time: same field set every bag
    /// query threads, always index-free (single-file until enrichment).
    pub(super) fn bag_context(&self) -> crate::model::witnesses::BagContext<'_> {
        crate::model::witnesses::BagContext {
            scopes: &self.scopes,
            symbols: &self.symbols,
            package_framework: &self.package_framework,
            module_index: None,
            package_parents: &self.package_parents,
            app_surface_consumers: &self.app_surface_consumers,
            lattice: crate::model::conventions::lattice_for(crate::model::conventions::PERL_LANGUAGE),

            member_spaces: crate::model::conventions::member_spaces_for(crate::model::conventions::PERL_LANGUAGE),
        }
    }

    pub(super) fn bag_query_variable(
        &self,
        name: &str,
        scope: ScopeId,
        point: crate::model::witnesses::ReadPoint,
    ) -> Option<InferredType> {
        if self.vars_bound {
            let place = crate::model::file_analysis::Place::variable(self.binding_of(name, point.at, scope).0);
            return crate::model::witnesses::query_variable_place(&self.bag, &self.bag_context(), &place, point);
        }
        crate::model::witnesses::query_variable_type(&self.bag, &self.bag_context(), name, scope, point)
    }

    /// What a narrowing subject holds at `point`, asked from `scope`.
    pub(super) fn bag_query_place(
        &self,
        place: &crate::model::file_analysis::Place,
        scope: ScopeId,
        point: Point,
    ) -> Option<InferredType> {
        crate::model::witnesses::query_place_type(&self.bag, &self.bag_context(), place, scope, crate::model::witnesses::ReadPoint::position(point))
    }

    /// Bag-routed lookup for a sub's return type by name. Goes through
    /// `query_sub_return_type` so symbol-declarative arity dispatch
    /// (`ReturnExprReducer` on `UnionOnArgs`), the per-Symbol stored
    /// return (`SubReturnReducer`), and cross-file imports (recurse
    /// into the cached module's bag) all compose. `arity_hint` is
    /// `None` for the
    /// chain-typer's invocant resolution since chain typing wants
    /// "what does this sub return when called as I see it being
    /// called" — for invocant resolution that's typically the
    /// zero-arg form (a chain like `app->routes` calls `app()` then
    /// `routes()` on its return).
    pub(super) fn bag_query_named_sub(&self, name: &str, arity_hint: Option<u32>) -> Option<InferredType> {
        let ctx = self.bag_context();
        crate::model::witnesses::query_sub_return_type(
            &self.bag,
            &self.symbols,
            name,
            arity_hint,
            None,
            Some(&ctx),
        )
    }

    /// Bag-routed lookup for a method-call expression's return type
    /// at its `Expr(span)`, where its brand overlays sit too. Mirrors `FileAnalysis::method_call_return_type_via_bag`
    /// but reads `&self.bag` (the in-progress builder bag). Includes
    /// the `FirstParam → ClassName` projection so chain-typer
    /// consumers see a concrete class instead of a parametric type.
    ///
    /// `receiver` populates `q.receiver` so `ReturnExpr::Receiver` /
    /// `Operator(RowOf(Receiver))` substitution evaluates correctly
    /// at the chase. Direct method calls (`$rs->find(...)`) pass the
    /// invocant's resolved type — for DBIC, that's the
    /// `Parametric(ResultSet)` flowing through chain typing.
    pub(super) fn bag_query_call(
        &self,
        span: Span,
        arity_hint: Option<u32>,
        receiver: Option<InferredType>,
    ) -> Option<InferredType> {
        use crate::model::witnesses::{
            FrameworkFact, ReducedValue, ReducerQuery, ReducerRegistry,
            WitnessAttachment,
        };
        let att = WitnessAttachment::Expr(span);
        let reg = ReducerRegistry::with_defaults();
        let ctx = self.bag_context();
        let q = ReducerQuery {
            attachment: &att,
            point: None,
            framework: FrameworkFact::Plain,
            arity_hint,
            receiver,
            args: Default::default(),
            context: Some(&ctx),
        };
        match reg.query(&self.bag, &q) {
            ReducedValue::Type(InferredType::FirstParam { package }) => {
                Some(InferredType::ClassName(package))
            }
            ReducedValue::Type(t) => Some(t),
            ReducedValue::FactMap(_) | ReducedValue::Effects(_) | ReducedValue::None => None,
        }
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
    /// The worklist driver calls `resolve_return_types` repeatedly
    /// until fixed point; without this clear-and-emit, each
    /// iteration would duplicate every arity witness in the bag.
    pub(super) fn emit_arity_return_witnesses(&mut self) {
        use crate::model::witnesses::{
            ArgGuard, ReturnExpr, Witness, WitnessAttachment, WitnessPayload, WitnessSource,
        };

        self.bag.remove_by_source_tag("arity_detection");

        // Group return arms by scope. Only scopes with at least one
        // Zero / Exact arm are arity-discriminated.
        let mut by_scope: std::collections::HashMap<
            ScopeId,
            Vec<(ArityBranch, Span)>,
        > = std::collections::HashMap::new();
        // A `Vec` + membership set rather than a bare `HashSet`: the emission
        // loop below walks this in order, and a `HashSet` would walk it in
        // hash order — different between two builds of the same file, which
        // makes the bag (and the cache blob minted from it) nondeterministic.
        // Document order, since `return_infos` is already in walk order.
        let mut discriminated: Vec<ScopeId> = Vec::new();
        let mut discriminated_seen: std::collections::HashSet<ScopeId> =
            std::collections::HashSet::new();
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
                by_scope.entry(ri.scope).or_default().push((branch, span));
            }
        }

        let mut to_push: Vec<Witness> = Vec::new();
        // Symbols whose arity union governs: their non-arity `return_arm_chain`
        // fallback must be retracted so a query at an arity the union DOESN'T
        // cover honestly answers None instead of the arm-join's arity-blind
        // merge (which subsumes `HashRef` under a fluent `$self` return — the
        // exact leak that made Mojo::DOM::attr report the invocant class at
        // arity 1).
        let mut authoritative_syms: Vec<SymbolId> = Vec::new();
        for scope in &discriminated {
            let arms = match by_scope.get(scope) {
                Some(a) => a,
                None => continue,
            };
            // Sort arms so narrow guards come before broad ones —
            // ReturnExprReducer's UnionOnArgs picks first-match.
            // Empty / Exact(N) before Default; ties broken by
            // source order (stable).
            // The KNOWN arm types (drop the unresolvable ones). Whether they
            // genuinely agree decides if the arity union must be authoritative
            // (retract the non-arity fallback) — see the retraction below.
            let known_arm_types: Vec<InferredType> = arms
                .iter()
                .filter_map(|(_, body_span)| self.bag_query_expr_span(*body_span))
                .collect();
            let mut sorted: Vec<(ArgGuard, ReturnExpr)> = Vec::new();
            // Guarded arms hold their arity even when their body doesn't type
            // yet: the read is lazy (the call's receiver, the index), and an
            // arm that never answers must leave its arity honestly empty
            // rather than ceding it to the fluent fall-through.
            // Pass 1a: exact-match guards (Empty / Exact) — most specific,
            // must precede the magnitude bands so a point arity claims its own
            // arm first (`unless @_` before `unless @_ > 1` at arity 0).
            for (branch, body_span) in arms {
                match branch {
                    ArityBranch::Zero => {
                        sorted.push((ArgGuard::Empty, ReturnExpr::Of(WitnessAttachment::Expr(*body_span))));
                    }
                    ArityBranch::Exact(n) => {
                        sorted.push((ArgGuard::Exact(*n), ReturnExpr::Of(WitnessAttachment::Expr(*body_span))));
                    }
                    _ => {}
                }
            }
            // Pass 1b: magnitude bands (AtMost / AtLeast) — narrower than the
            // fluent Any arm, broader than an exact point.
            for (branch, body_span) in arms {
                match branch {
                    ArityBranch::AtMost(n) => {
                        sorted.push((ArgGuard::AtMost(*n), ReturnExpr::Of(WitnessAttachment::Expr(*body_span))));
                    }
                    ArityBranch::AtLeast(n) => {
                        sorted.push((ArgGuard::AtLeast(*n), ReturnExpr::Of(WitnessAttachment::Expr(*body_span))));
                    }
                    _ => {}
                }
            }
            // Pass 2: Default arm(s). Fold to a single fall-through branch
            // — multiple Default arms with disagreeing types lose
            // their disagreement signal here; the per-arm fold
            // runs separately (`seed_return_types_from_bag`) and is
            // what surfaces ambiguity in the writeback.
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
                .filter_map(|(b, _)| match b {
                    ArityBranch::AtMost(n) => Some(*n),
                    _ => None,
                })
                .max();
            let mut default_arm: Option<Span> = None;
            for (branch, body_span) in arms {
                if matches!(branch, ArityBranch::Default) && self.bag_query_expr_span(*body_span).is_some() {
                    default_arm = Some(*body_span);
                }
            }
            if let Some(body_span) = default_arm {
                let guard = match atmost_ceiling {
                    Some(n) => ArgGuard::AtLeast(n.saturating_add(1)),
                    None => ArgGuard::Any,
                };
                sorted.push((guard, ReturnExpr::Of(WitnessAttachment::Expr(body_span))));
            }
            if sorted.is_empty() {
                continue;
            }
            let Some(sym_id) = self.find_sub_symbol_for_scope(*scope) else { continue };
            // Retract the non-arity `return_arm_chain` fallback ONLY when the
            // known arms genuinely DISAGREE (Mojo::DOM::attr: HashRef vs the
            // fluent $self). Then a gap arity honestly answers None instead of
            // the arm-join's fluent leak. When the arms AGREE (Path::Tiny::path
            // — every branch returns the invocant class), the arm-join is the
            // correct answer at any arity AND at the no-hint query hover uses,
            // so the fallback must stay. "Agree" excludes the lossy
            // Object-subsumes-HashRef dominance — that's a merge, not agreement.
            // An arm that doesn't type yet can't be shown to agree, so it
            // keeps the union authoritative too.
            if known_arm_types.len() < arms.len() || arms_genuinely_agree(&known_arm_types, &self.bag_context()).is_none() {
                authoritative_syms.push(sym_id);
            }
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

    /// The seed pass — pure read. For every Sub/Method scope, query
    /// `Symbol(sub_id)` through the registry; the registry
    /// materializes through whatever edge chain the bag carries
    /// (`Edge(SymbolReturnArm(_))` for explicit returns,
    /// `Edge(Expr(tail_span))` for implicit returns —
    /// pushed by `populate_witness_bag`,
    /// `ReturnExpr(UnionOnArgs{..})` for arity-discriminated subs,
    /// `Plugin + InferredType` for plugin overrides). No bag
    /// writes — the seed pass only builds the name-keyed
    /// `return_types` map for downstream consumers (call-binding
    /// propagation, hash-key fixup) and the per-sym provenance
    /// entries.
    ///
    /// Provenance: records `ReducerFold { reducer: "return_arms" }`
    /// unless `self.type_provenance` already carries a stronger entry
    /// (`PluginOverride`, `Delegation`) — those are written upstream
    /// (`apply_type_overrides`, synthesis sites) and must survive the
    /// seed pass, otherwise `--dump-package` would lose the
    /// "why did this come from a plugin?" story.
    pub(super) fn seed_return_types_from_bag(
        &mut self,
        reg: &crate::model::witnesses::ReducerRegistry,
        method_sym_by_name: &std::collections::HashMap<String, Vec<usize>>,
    ) -> (
        std::collections::HashMap<String, InferredType>,
        std::collections::HashMap<String, crate::model::file_analysis::TypeProvenance>,
    ) {
        use crate::model::witnesses::{
            FrameworkFact, ReducedValue, ReducerQuery, WitnessAttachment,
        };
        let mut return_types: std::collections::HashMap<String, InferredType> =
            std::collections::HashMap::new();
        let mut return_provenance: std::collections::HashMap<
            String,
            crate::model::file_analysis::TypeProvenance,
        > = std::collections::HashMap::new();

        let ctx = self.bag_context();

        let mut updates: Vec<(SymbolId, String, InferredType)> = Vec::new();

        for scope in &self.scopes {
            let sub_name = match &scope.kind {
                ScopeKind::Sub { name } | ScopeKind::Method { name } => name.clone(),
                _ => continue,
            };

            let sub_sym_id = method_sym_by_name
                .get(&sub_name)
                .and_then(|cands| {
                    cands.iter().map(|&i| &self.symbols[i]).find(|s| {
                        s.span.start <= scope.span.start && scope.span.end <= s.span.end
                    })
                })
                .map(|s| s.id);

            // Single source: registry query on `Symbol(sub_id)`.
            // Materialization handles every edge:
            //   - `Edge(SymbolReturnArm(_))` for explicit returns
            //   - `Edge(Expr(tail_span))` for implicit returns
            //     (pushed by `populate_witness_bag`)
            //   - `ReturnExpr(UnionOnArgs{...})` for framework /
            //     arity-discriminated subs
            //   - `Plugin + InferredType` for plugin overrides
            let resolved = sub_sym_id.and_then(|id| {
                let att = WitnessAttachment::Symbol(id);
                let q = ReducerQuery {
                    attachment: &att,
                    point: None,
                    framework: FrameworkFact::Plain,
                    arity_hint: None,
                    receiver: None,
                    args: Default::default(),
                    context: Some(&ctx),
                };
                match reg.query(&self.bag, &q) {
                    ReducedValue::Type(t) => Some(t),
                    ReducedValue::FactMap(_) | ReducedValue::Effects(_) | ReducedValue::None => None,
                }
            });

            if let (Some(rt), Some(sid)) = (resolved, sub_sym_id) {
                updates.push((sid, sub_name, rt));
            }
        }

        for (sid, sub_name, rt) in updates {
            return_types.insert(sub_name.clone(), rt);
            // Don't overwrite a stronger upstream provenance —
            // `PluginOverride` (from `apply_type_overrides`) and
            // `Delegation` (from synthesis sites) record *why* a
            // type came in by a path the reducer fold doesn't see.
            // The bag's answer is the same value, but the
            // provenance story would lose its source if we
            // clobbered it with `ReducerFold { return_arms }`.
            let preserve = matches!(
                self.type_provenance.get(&sid),
                Some(
                    crate::model::file_analysis::TypeProvenance::PluginOverride { .. }
                    | crate::model::file_analysis::TypeProvenance::Delegation { .. }
                )
            );
            if !preserve {
                // Tag an optional return so `--dump-package` explains the
                // `{T, undef}` join that produced it.
                let mut evidence = vec!["symbol_bag".to_string()];
                if matches!(
                    return_types.get(&sub_name),
                    Some(InferredType::Optional(_))
                ) {
                    evidence.push("optional_join".into());
                }
                return_provenance.insert(
                    sub_name,
                    crate::model::file_analysis::TypeProvenance::ReducerFold {
                        reducer: "return_arms".into(),
                        evidence,
                    },
                );
            }
        }
        (return_types, return_provenance)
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
    /// Plugin overrides surface through the seed pass's registry
    /// query (PluginOverrideReducer is registered first);
    /// `seed_return_types_from_bag` preserves the existing
    /// `PluginOverride` entry in `self.type_provenance` so the
    /// plugin source story survives `--dump-package`.
    ///
    /// Idempotent across re-runs: `bag.remove_by_source_tag("local_return")`
    /// (and `"plugin_bridge"` / `"inheritance"`) at the start of every
    /// call drops the prior pass's witnesses before re-emitting. The
    /// worklist driver calls `resolve_return_types` repeatedly until
    /// fixed point; without this clear-and-emit, each iteration would
    /// duplicate every sub's writeback witnesses.
    pub(super) fn write_back_sub_return_types(
        &mut self,
        return_provenance: &std::collections::HashMap<
            String,
            crate::model::file_analysis::TypeProvenance,
        >,
    ) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};

        self.bag.remove_by_source_tag("local_return");
        self.bag.remove_by_source_tag("plugin_bridge");
        self.bag.remove_by_source_tag("inheritance");

        // The bag is canonical — walk-time synthesis pushes
        // `Symbol(sid)` witnesses directly (Plugin overrides, plugin
        // synth, return arm chains, implicit-return edges from
        // `populate_witness_bag`, ReturnExpr arity unions). The seed
        // pass's job is purely to read the registry's answer per sym
        // and surface it in the name-keyed `return_types` map for
        // downstream consumers (call-binding propagation, hash-key
        // fixup). Writeback (below) mirrors per-sym answers onto
        // `Member` via edges.
        for sym in &self.symbols {
            if !matches!(sym.kind, SymKind::Sub | SymKind::Method) {
                continue;
            }
            if let Some(prov) = return_provenance.get(&sym.name) {
                self.type_provenance.insert(sym.id, prov.clone());
            }
        }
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

    /// `CallBindingPropagator` — not a witness reducer, just the
    /// bag-and-TC sync pass that runs after the fold. For each
    /// `my $cfg = get_config()` binding recorded
    /// during the walk, push BOTH the legacy `TypeConstraint` and the
    /// corresponding `Variable` witness so any later bag query about
    /// `$cfg` sees the call-resolved type without a separate sync pass.
    /// Inline expression propagation (`get_config()->{key}` without an
    /// intermediate variable) is a separate code path — not handled here.
    ///
    /// Idempotent across re-runs — each binding's witness is REPLACED
    /// (targeted remove at its own attachment+point, then re-push) when
    /// the callee's return type is currently known, so refinement flows
    /// through without duplication. A binding whose callee answer is
    /// currently unknown KEEPS its previously-published witness: in a
    /// recursive cluster (`my $t = FetchObject(...); return $t;` —
    /// Config::Universal, File::stat::Extra) the published witness is
    /// itself what resolves the recursive return arm, and the arms then
    /// DISAGREE → the sub's answer drops to None → a wholesale
    /// clear-and-emit would retract the witness → the arm un-resolves →
    /// the answer comes back → period-2 oscillation, and the fold rides
    /// the 64-iteration bail every build. Never retracting is the
    /// monotone repair: the cluster settles (deterministically) instead
    /// of flipping.
    pub(super) fn propagate_call_bindings_to_constraints(
        &mut self,
        return_types: &std::collections::HashMap<String, InferredType>,
    ) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};

        // Batched: collect every replacement first, then ONE bulk removal and
        // the pushes. The per-binding remove-then-push spelling costs a full
        // bag retain + index rebuild PER BINDING — O(bindings * bag), the
        // dominant term of the giant-file fold (~22 s of a 46k-line file's
        // 30 s build). Each (attachment, point) names one binding site, so
        // removing them together is equivalent.
        let mut to_remove: Vec<(WitnessAttachment, tree_sitter::Point)> = Vec::new();
        let mut to_push: Vec<Witness> = Vec::new();
        for binding in &self.call_bindings {
            let crate::model::file_analysis::CallHolder::Variable(variable) = &binding.holder else { continue };
            let call = &self.refs[binding.call.0 as usize];
            // A method's value is its `Invoke` edge, typed on the receiver.
            if !matches!(call.kind, RefKind::FunctionCall) {
                continue;
            }
            let func_name = &call.target_name;
            let rt = return_types
                .get(func_name)
                .cloned()
                .or_else(|| crate::model::builtins::builtin_return_type(func_name));
            if let Some(rt) = rt {
                let w = self.bound_witness(Witness {
                    attachment: WitnessAttachment::Variable {
                        name: variable.clone(),
                        scope: binding.scope,
                    },
                    source: WitnessSource::Builder("call_binding".into()),
                    payload: WitnessPayload::InferredType(rt),
                    span: Span {
                        start: binding.span.start,
                        end: binding.span.start,
                    },
                });
                to_remove.push((w.attachment.clone(), binding.span.start));
                to_push.push(w);
            }
        }
        self.bag.remove_attachment_sources_at(&to_remove, "call_binding");
        for w in to_push {
            self.bag.push(w);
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
    /// inferred Symbol+InferredType evidence in the same fold. Direct
    /// writes to `Symbol.return_type` happen later in
    /// `resolve_return_types`, sourced from the bag — this keeps the
    /// override flow uniform with the rest of the type-inference
    /// pipeline (no parallel "pinned by override" path).
    pub(super) fn apply_type_overrides(&mut self) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};

        // Snapshot first — can't borrow self.plugins while mutating
        // self.bag + self.type_provenance below.
        let pairs: Vec<(String, plugin::TypeOverride)> = self.plugins
            .overrides()
            .map(|(id, o)| (id.to_string(), o.clone()))
            .collect();
        if pairs.is_empty() {
            return;
        }
        let zero = Span {
            start: Point { row: 0, column: 0 },
            end: Point { row: 0, column: 0 },
        };
        for (plugin_id, ov) in pairs {
            // A `Method` override is a framework fact about a class —
            // "method `name` on `class` returns T" — independent of
            // whether that class is defined locally. Publish it on the
            // class-keyed attachment so a method call resolves through
            // `MemberReturnsReducer` even when the home class (e.g.
            // `Mojolicious::Routes::Route`) lives in external @INC and
            // isn't indexed: the declarative type IS the answer, no
            // local symbol required. This is what lets a route-builder
            // chain (`$r->any(...)->to(...)`) keep its receiver typed —
            // and therefore brand — without a vendored Mojolicious.
            // Sub overrides stay symbol-keyed (they name a package
            // function, not a class method).
            let payload = ov.return_type.as_ref().map(|r| match r {
                plugin::OverrideReturn::Type(t) => WitnessPayload::InferredType(t.clone()),
                plugin::OverrideReturn::Expr(e) => WitnessPayload::ReturnExpr(e.clone()),
            });
            let effect = ov.ends.as_deref().map(|e| {
                WitnessPayload::Effect(crate::model::witnesses::Effect::Ends(plugin::OverrideEnds::set(e)))
            });
            if let plugin::OverrideTarget::Method { class, name } = &ov.target {
                if let Some(payload) = &payload {
                    self.push_witness(Witness {
                        attachment: WitnessAttachment::returns_of(class.clone(), name.clone()),
                        source: WitnessSource::Plugin(plugin_id.clone()),
                        payload: payload.clone(),
                        span: zero,
                    });
                }
                if let Some(effect) = &effect {
                    self.push_witness(Witness {
                        attachment: WitnessAttachment::effects_of(class.clone(), name.clone()),
                        source: WitnessSource::Plugin(plugin_id.clone()),
                        payload: effect.clone(),
                        span: zero,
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

    /// The keys a plugin says a method reads from the hash at a place
    /// (`input_keys()`), minted with their docs in the file that declares
    /// the method, at its name. The owner is the method's input at that
    /// place, by the parameter mapping a call's keys take (`slot_at_place`),
    /// so `$minion->enqueue(t => [], { priority => 5 })` names them through
    /// its callee.
    pub(super) fn install_input_keys(&mut self) {
        use crate::build::plugin::OverrideTarget;
        let entries: Vec<crate::build::plugin::InputKeys> = self.plugins.input_keys().cloned().collect();
        for entry in entries {
            let (package, name, receiver) = match &entry.target {
                OverrideTarget::Method { class, name } => {
                    (Some(class.as_str()), name.as_str(), Some(crate::model::conventions::PERL_SPELLINGS.receiver))
                }
                OverrideTarget::Sub { package, name } => (package.as_deref(), name.as_str(), None),
            };
            let Some(sub) = self.symbols.iter().find(|s| {
                matches!(s.kind, SymKind::Sub | SymKind::Method) && s.name == name && s.package.as_deref() == package
            }) else {
                continue;
            };
            let SymbolDetail::Sub { params, .. } = &sub.detail else { continue };
            let slot = crate::model::file_analysis::slot_at_place(params, receiver, entry.place);
            let owner = HashKeyOwner::input_of(sub, &self.namespace_ranges).with_slot(slot);
            let (at, scope, pkg) = (sub.selection_span, sub.scope, sub.package.clone());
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
    /// its last statement) returns that lexical's keys: the variable's key
    /// group becomes `Sub{pkg, sub}`, and each key's first site is its def —
    /// the mirror of `bind_collected_keys` for a parameter. Runs after the
    /// class upgrade, so a variable typed to a class keeps its class owner.
    pub(super) fn bind_returned_keys(&mut self) {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let mut returned: std::collections::HashMap<HashKeyOwner, HashKeyOwner> = std::collections::HashMap::new();
        for w in self.bag.all() {
            let (WitnessAttachment::SymbolReturnArm(sub), WitnessPayload::Edge(arm @ WitnessAttachment::Expr(_))) =
                (&w.attachment, &w.payload)
            else {
                continue;
            };
            // The arm is the value of a lexical: its place, whole.
            let Some(var) = self.bag.iter_attachment(arm).find_map(|v| match &v.payload {
                WitnessPayload::Edge(WitnessAttachment::Place(p)) if p.path.is_empty() => match p.root {
                    crate::model::file_analysis::Binding::Lexical(sid) => Some(sid),
                    _ => None,
                },
                _ => None,
            }) else {
                continue;
            };
            let var = &self.symbols[var.0 as usize];
            let (name, def_scope) = (var.name.clone(), var.scope);
            let sub = &self.symbols[sub.0 as usize];
            if crate::model::conventions::is_constructor_name(&sub.name) {
                continue;
            }
            let group = HashKeyOwner::Variable { name, def_scope };
            let owner = HashKeyOwner::Sub { package: sub.package.clone(), name: sub.name.clone() };
            returned.entry(group).or_insert(owner);
        }
        if returned.is_empty() {
            return;
        }
        let mut minted: Vec<(String, Span, ScopeId, HashKeyOwner)> = Vec::new();
        let mut declared: std::collections::HashSet<(HashKeyOwner, String)> = std::collections::HashSet::new();
        for r in self.refs.iter_mut() {
            if !matches!(r.kind, RefKind::HashKeyAccess { .. }) {
                continue;
            }
            let Some(owner) = r.hash_key_owner().and_then(|g| returned.get(g).cloned()) else { continue };
            if declared.insert((owner.clone(), r.target_name.clone())) {
                minted.push((r.target_name.clone(), r.span, r.scope, owner.clone()));
            }
            r.bind_hash_key_owner(owner);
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

    pub(super) fn bind_collected_keys(&mut self) {
        use crate::model::file_analysis::InputSlot;
        let mut declared: std::collections::HashSet<(HashKeyOwner, String)> = std::collections::HashSet::new();
        let mut minted: Vec<(String, Span, ScopeId, HashKeyOwner)> = Vec::new();
        for r in self.refs.iter_mut() {
            if !matches!(r.kind, RefKind::HashKeyAccess { .. }) {
                continue;
            }
            let Some(HashKeyOwner::Variable { name, def_scope }) = r.hash_key_owner() else { continue };
            let scope = &self.scopes[def_scope.0 as usize];
            let Some(callable) = scope.owner.map(|id| &self.symbols[id.0 as usize]) else { continue };
            let SymbolDetail::Sub { params, .. } = &callable.detail else { continue };
            // `%args` collects the names a call passes; `$o` (`$o->{key}`)
            // holds the hash the argument at its place is.
            let slot = match params.iter().enumerate().find(|(_, p)| p.name == *name) {
                Some((_, p)) if p.pass == ParamPass::RestNamed => InputSlot::Named,
                Some((j, p)) if matches!(p.pass, ParamPass::Positional | ParamPass::Either) && !p.is_invocant => {
                    InputSlot::At(j as u16)
                }
                _ => continue,
            };
            let owner = HashKeyOwner::input_of(callable, &self.namespace_ranges).with_slot(slot);
            if declared.insert((owner.clone(), r.target_name.clone())) {
                minted.push((r.target_name.clone(), r.span, r.scope, owner.clone()));
            }
            r.bind_hash_key_owner(owner);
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
        // A value call's keys are its callable's, where the operand's value
        // names one in this file; else the call decides at query time.
        for (args, operand) in std::mem::take(&mut self.pending_value_call_keys) {
            let r = &self.refs[operand];
            let held = self.bag_query_variable(&r.target_name, r.scope, crate::model::witnesses::ReadPoint::position(r.span.start));
            let call = crate::model::witnesses::RefIdx(operand as u32);
            let gate = match held.as_ref().and_then(InferredType::held_callable) {
                Some(crate::model::file_analysis::HeldCallable::Symbol(sid)) => {
                    Gate::Strict(HashKeyOwner::input_of(&self.symbols[sid.0 as usize], &self.namespace_ranges))
                }
                Some(crate::model::file_analysis::HeldCallable::Named { package, name }) => {
                    let owner = HashKeyOwner::named_input(Some(package.to_string()), name);
                    if self.declares_input(&owner) { Gate::Strict(owner) } else { Gate::StrictOrDefer(owner, call) }
                }
                None => Gate::Deferred(call),
            };
            self.emit_call_arg_key_accesses(args, gate, None);
        }
        for (args, call, name, here) in std::mem::take(&mut self.pending_call_arg_keys) {
            let pinned = self.refs[call].resolved_package().map(str::to_string);
            // A callee this file does not declare (imported, or another
            // package's) takes what its own file says: a key the local table
            // lacks binds to the call, and its owner is read off the call
            // with the index in hand.
            let package = pinned.or(here);
            // A builtin or a keyword a framework installed (`has`, `extends`)
            // is no callable taking names: the framework reads its arguments.
            let at = self.import_scope_at(self.refs[call].span.start);
            let framework = crate::model::builtins::is_builtin(&name)
                || self.imports.keyword(at, &name)
                || self.framework_read.contains(&args.id());
            let owner = HashKeyOwner::named_input(package, name);
            let elsewhere = !framework && !self.declares_input(&owner);
            let gate = if elsewhere {
                Gate::StrictOrDefer(owner, crate::model::witnesses::RefIdx(call as u32))
            } else {
                Gate::Strict(owner)
            };
            self.emit_call_arg_key_accesses(args, gate, None);
        }
    }

    pub(super) fn resolve_hash_key_owners(&mut self) {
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

        let owner_class: std::collections::HashMap<usize, String> = self
            .refs
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                let RefKind::HashKeyAccess { var_text, .. } = &r.kind else { return None };
                if r.hash_key_owner().is_some() {
                    return None;
                }
                // The producer names the container canonically (`$h{k}` is
                // `%h`, `$h->{k}` is `$h`), so the name is the lookup.
                let t = self.bag_query_variable(var_text, r.scope, r.read_point())?;
                Some((i, t.hash_key_class()?.to_string()))
            })
            .collect();

        for (i, r) in self.refs.iter_mut().enumerate() {
            if let RefKind::HashKeyAccess { ref var_text, .. } = r.kind {
                if r.hash_key_owner().is_some() { continue; }

                let vt = var_text.clone();

                // The variable's type at the access, edges chased.
                // `hash_key_class()` so a Parametric narrows to its row-class
                // arg; for anything else it is the dispatch class.
                if let Some(cn) = owner_class.get(&i) {
                    r.bind_hash_key_owner(HashKeyOwner::Class(cn.clone()));
                    continue;
                }

                // Fall back to variable identity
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
