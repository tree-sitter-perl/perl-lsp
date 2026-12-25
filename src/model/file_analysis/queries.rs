//! Scope/variable/type query methods: scope walks, bag-routed type lookups,
//! expression typing, member-op diagnostics.

use super::*;
use crate::model::witnesses::{ReadPoint, Reads};

impl FileAnalysis {
    /// How this analysis's language spells names (`PackFacts::names`).
    pub fn names(&self) -> &NameSpellings {
        &self.pack.names
    }

    /// The file this is the analysis of, when its builder was told.
    pub fn origin(&self) -> Option<&std::path::Path> {
        self.origin.as_deref()
    }

    /// Say which file this is the analysis of — before any query runs on
    /// it, since a recursion its bag closes names its declarations by it.
    pub fn set_origin(&mut self, file: Option<&std::path::Path>) {
        self.origin = file.map(std::path::Path::to_path_buf);
    }

    /// The names this file is loaded as — what an import path completes
    /// to — by its language's `FileIdentity`, given the names it is
    /// registered under. `registered` is the registration's own record,
    /// read from the whole analysis: a resident copy's symbols may be gone.
    pub fn identity_names(&self, registered: &[(String, bool)]) -> Vec<String> {
        use crate::model::conventions::FileIdentity;
        match crate::model::conventions::conventions_of(&self.language).file_identity {
            FileIdentity::Packages => registered.iter().map(|(name, _)| name.clone()).collect(),
            FileIdentity::Classes => registered.iter().filter(|(_, class)| *class).map(|(name, _)| name.clone()).collect(),
            FileIdentity::FileModule => {
                let sep = self.names().use_map_sep();
                self.pack.file_module.as_ref().zip(sep).map(|(m, sep)| m.identity(sep)).into_iter().collect()
            }
        }
    }

    /// The namespaces this file's language holds members in.
    pub fn member_spaces(&self) -> &'static MemberSpaces {
        crate::model::conventions::member_spaces_for(&self.language)
    }

    /// Where `var` is bound inside `scope` — the earliest declaring
    /// `Variable` symbol within the scope's span. The anchor every fact
    /// about a parameter lands at (a declaration's write marker retires
    /// only what lies strictly before it); `None` when nothing declares it.
    pub fn binding_site_of(&self, var: &str, scope: ScopeId) -> Option<Point> {
        let owner = self.scopes.get(scope.0 as usize)?.owner?;
        match &self.symbol(owner).detail {
            SymbolDetail::Sub { params, .. } => params.iter().find(|p| p.name == var)?.binding_site,
            _ => None,
        }
    }

    /// Whether `hint` is on at `at` in `scope`.
    pub fn hint_at(&self, scope: ScopeId, at: Point, hint: LexicalHint) -> bool {
        hint_in(&self.scopes, scope, at, hint)
    }

    /// Whether every variable must be declared at `at` in `scope` — Perl
    /// without `strict` creates globals on first mention.
    pub fn declaration_required_at(&self, scope: ScopeId, at: Point) -> bool {
        self.hint_at(scope, at, LexicalHint::RequireDeclaration)
    }

    /// Every use of a variable no declaration reaches that `use strict
    /// 'vars'` rejects: the refs bound to an implicit global where
    /// declarations are required, minus the names strict exempts
    /// (`$a`/`$b`) and those another file declares for the package.
    /// Declarations a `use` brings in (Exporter's `qw($x)`) are the caller's
    /// to rule out — they need the producer's surface.
    pub fn undeclared_variable_uses<'a>(&'a self, index: Option<&'a dyn CrossFileLookup>) -> impl Iterator<Item = &'a Ref> + 'a {
        // A qualified `$main::x` names its package, so strict accepts it.
        self.refs().iter().filter(move |r| {
            self.declaration_required_at(r.scope, r.span.start)
                && r.qualified_var_target(self.names()).is_none()
                && self.implicit_global(r).is_some_and(|s| !crate::model::conventions::is_strict_vars_exempt(&s.name))
                && self.global_declared_in(r, index).is_empty()
        })
    }

    /// The global `r` names that this file only uses, never declares.
    fn implicit_global(&self, r: &Ref) -> Option<&Symbol> {
        let s = self.symbol(r.resolved_symbol()?);
        matches!(s.detail, SymbolDetail::Variable { decl_kind: DeclKind::Implicit, .. }).then_some(s)
    }

    /// The other files that declare the global `r` names for its whole
    /// package (`use vars`), when this file does not.
    pub fn global_declared_in(&self, r: &Ref, index: Option<&dyn CrossFileLookup>) -> Vec<std::sync::Arc<super::CachedModule>> {
        let (Some(index), Some(s)) = (index, self.implicit_global(r)) else { return Vec::new() };
        index.declaring_files(s.package.as_deref().unwrap_or(crate::model::conventions::PERL_ROOT_PACKAGE), &s.name)
    }

    /// Where this file declares `name` for all of `package`.
    pub fn package_wide_declaration(&self, package: &str, name: &str) -> Option<&Symbol> {
        self.symbols.iter().find(|s| {
            matches!(s.detail, SymbolDetail::Variable { decl_kind: DeclKind::PackageWide, .. })
                && s.name == name
                && s.package.as_deref() == Some(package)
        })
    }

    // ---- Query methods ----

    /// Find the innermost scope containing a point.
    pub fn scope_at(&self, point: Point) -> Option<ScopeId> {
        innermost_scope_at(&self.scopes, point)
    }

    /// What `start` is inside, innermost first (`scope_chain_of`) — a
    /// containment climb that lists no names.
    pub fn scope_chain(&self, start: ScopeId) -> Vec<ScopeId> {
        scope_chain_of(&self.scopes, start)
    }

    /// Where a name used in `from` is looked up (`lookup_chain`).
    pub fn lookup_chain(&self, from: ScopeId) -> LookupChain {
        lookup_chain(&self.scopes, from)
    }

    /// Every symbol a use written in `from` can name bare, wherever it is
    /// declared in its scope (`LookupChain::bindings`).
    pub fn bindings_seen_from(&self, from: ScopeId) -> Vec<&Symbol> {
        self.lookup_chain(from).bindings(&self.symbols).collect()
    }

    /// Whether completion offers `sym` at `point`. A local its first write
    /// declares (`SymbolFlags::SCOPE_WIDE`) binds from the top of its body,
    /// but is offered only where a write of it reaches: below that write in
    /// the body that writes it (Perl's `my` rule), and in a loop whose head
    /// carries it round from a later pass. A body nested in it runs later,
    /// so there it is offered wherever the write sits. Binding, goto-def and
    /// types keep the scope-wide view.
    pub fn in_completion_view(&self, sym: &Symbol, point: Point) -> bool {
        if !sym.flags.contains(SymbolFlags::SCOPE_WIDE) {
            return true;
        }
        let body = self.scope_at(point).and_then(|s| callable_reach(&self.scopes, s).last());
        body != Some(sym.scope) || sym.selection_span.start < point || self.loop_carries(sym.id, point)
    }

    /// Whether a loop around `point` carries `sym` into its head: its value
    /// on a later pass reaches the point.
    fn loop_carries(&self, sym: SymbolId, point: Point) -> bool {
        use crate::model::witnesses::{JoinRole, WitnessAttachment, WitnessPayload};
        let place = WitnessAttachment::Place(Box::new(Place::variable(Binding::Lexical(sym))));
        let within = |of: &Span| of.start <= point && point <= of.end;
        self.witnesses.iter_attachment(&place).any(|w| {
            w.span.start <= point
                && matches!(&w.payload, WitnessPayload::Edge(WitnessAttachment::Join { role: JoinRole::Head, of, .. }) if within(of))
        })
    }

    /// Get the scope struct by ID.
    pub fn scope(&self, id: ScopeId) -> &Scope {
        &self.scopes[id.0 as usize]
    }

    /// Get the symbol struct by ID.
    pub fn symbol(&self, id: SymbolId) -> &Symbol {
        &self.symbols[id.0 as usize]
    }

    /// Find all symbols visible at a point (walks scope chain).
    pub fn visible_symbols(&self, point: Point) -> Vec<&Symbol> {
        let scope = match self.scope_at(point) {
            Some(s) => s,
            None => return Vec::new(),
        };
        // Declared before the point, or a sub/package/class.
        self.lookup_chain(scope)
            .bindings(&self.symbols)
            .filter(|sym| {
                sym.span.start <= point
                    || matches!(sym.kind, SymKind::Sub | SymKind::Method | SymKind::Package | SymKind::Class)
            })
            .collect()
    }

    /// Resolve a variable name to its declaration at a given point.
    /// Returns the innermost-scope match (Perl lexical scoping).
    /// Whether `name` at `point` is a method's receiver: the variable it
    /// resolves to is the one its producer flagged `RECEIVER`.
    pub fn is_receiver_at(&self, name: &str, point: Point) -> bool {
        self.resolve_variable(name, point).is_some_and(|s| s.flags.contains(SymbolFlags::RECEIVER))
    }

    /// The declaration a use of the variable `name` at `point` names: the
    /// binders' rule asked by name (`variable_binding`), so it agrees with
    /// the binding on a ref of that spelling there. A global nothing
    /// declares is no declaration.
    pub fn resolve_variable(&self, name: &str, point: Point) -> Option<&Symbol> {
        match self.variable_use_at(name, point)? {
            VariableUse::Declared(id) => Some(self.symbol(id)),
            VariableUse::Global { .. } | VariableUse::GatedOur => None,
        }
    }

    /// The pointer/reference declarator stack of the in-scope variable
    /// `name` at `point` — the receiver shape the member-access operator-DX
    /// reads. `Some([])` is a known value (expects `.`); `None` means no
    /// such variable resolved (don't offer a correction).
    pub fn var_deref_stack_at(&self, name: &str, point: Point) -> Option<&[DerefStep]> {
        self.resolve_variable(name, point).map(|s| s.deref_stack.as_slice())
    }

    /// Each READ of a moved place (`x`, `other.msg`) after its `std::move`
    /// and before it is given a value again — a use-after-move bug. The
    /// moved-from region runs from the move call to the earliest FlowEdge
    /// rebinding the root (the SAME edge-driven cutoff narrowing uses,
    /// `rebind_index`) or write of the moved part, or the enclosing scope's
    /// end. The reads are the move's own (`MoveSite::reads`): keyed by the
    /// root's declaration, so a same-named var elsewhere never matches, and
    /// by path, so a sibling member of a moved member is no read of it.
    /// Returns (moved subject as written, read span).
    ///
    /// The check is deliberately the DECIDABLE subset: it flags only a
    /// straight-line moved-then-used LOCAL. Three conservative gates keep it
    /// honest (false positives are worse than false negatives for a
    /// diagnostic — when unsure, stay silent); each is verified to zero the
    /// FPs on real library headers (spdlog/fmt), see
    /// `docs/adr/use-after-move.md`:
    ///  - GATE B (in-function): the move must be lexically inside a function
    ///    body. A member-initializer / delegating-ctor init-list move lands in
    ///    the class/namespace scope, not the ctor body, and can't be bounded.
    ///  - GATE C (straight-line): a move nested — relative to its scope —
    ///    inside a conditional / loop / switch / ternary / preproc branch is
    ///    not straight-line; proving the read is reached only after the move
    ///    needs path-sensitivity this tier lacks.
    ///  - GATE E (locals only): a moved PARAMETER is a forwarding /
    ///    subobject-move idiom, not flagged.
    /// What stays out: any use that needs true path-sensitivity (a use in a
    /// different branch arm, a loop-carried move, a reset via a by-mutable-ref
    /// call), and moves of a parameter or of a part of one.
    pub fn use_after_move_reads(&self) -> Vec<(String, Span)> {
        let key = |p: &Point| (p.row, p.column);
        let contains = |outer: &Span, inner: &Span| {
            key(&outer.start) <= key(&inner.start) && key(&inner.end) <= key(&outer.end)
        };
        let mut out = Vec::new();
        if self.pack.moved_from.is_empty() {
            return out;
        }
        let rebinds = self.rebind_index();
        for m in &self.pack.moved_from {
            let (move_span, move_scope) = (&m.call, &m.scope);
            let scope_span = self.scope(*move_scope).span;
            // GATE B (in-function): only a move that is lexically inside SOME
            // function body is executable straight-line code we can reason
            // about. A move whose scope chain has no Sub/Method — a member-
            // initializer / delegating-ctor init list lands in the class or
            // namespace scope, NOT the ctor body — can't be bounded, so it is
            // never flagged. This is what silences the move-constructor floods
            // on real headers (spdlog/fmt), where an init-list move shares a
            // broad scope with every same-named param and member.
            if !scope_chain_of(&self.scopes, *move_scope).iter().any(|s| {
                matches!(
                    self.scope(*s).kind,
                    ScopeKind::Sub { .. } | ScopeKind::Method { .. }
                )
            }) {
                continue;
            }
            // GATE C (straight-line): a move nested — relative to its enclosing
            // scope — inside a conditional / loop / switch / ternary / preproc
            // branch is not straight-line: the read may be reachable without the
            // move, or the move may run every loop iteration, and proving
            // otherwise needs path-sensitivity this tier doesn't have. Braced
            // if/else arms are their OWN scope, so their region starts BEFORE
            // the arm and is not `contains`ed by it — those stay flaggable
            // (a same-arm read is a real bug); only the non-scope constructs
            // (braceless arms, loop/switch bodies, ternary, preproc) gate here.
            let straight_line = !self.pack.control_regions.iter().any(|g| {
                contains(&scope_span, g) && contains(g, move_span)
            });
            if !straight_line {
                continue;
            }
            // GATE E (locals only): a moved PARAMETER is a forwarding /
            // subobject-move idiom — move-constructors and `operator=` move
            // the rvalue-ref param into a base/member subobject and then read
            // sibling members, which this tier can't tell from a real bug: the
            // base subobject a whole-parameter move feeds is decided by the
            // callee's parameter type, which no capture states. Only moves of
            // LOCALS are flagged. This is what clears the last real-header FPs.
            // A member of the elided receiver is no parameter, and nothing
            // in the body rebinds the receiver.
            let root = match &m.place.root {
                Binding::Lexical(root) => {
                    let decl = self.symbol(*root);
                    if self.pack.param_regions.iter().any(|pr| contains(pr, &decl.selection_span)) {
                        continue;
                    }
                    Some(Place::variable(m.place.root.clone()))
                }
                Binding::Receiver(_) => None,
                Binding::Package(..) | Binding::Arguments(_) => continue,
            };
            // The moved-from state holds over the rest of the move's scope, up
            // to a rebind of its root or a reset of the moved place there.
            let region = Span { start: move_span.end, end: scope_span.end };
            let reset = m.resets.iter().map(|s| s.start).filter(|p| key(p) > key(&move_span.end)).min_by_key(key);
            let cuts = [root.and_then(|r| rebinds.earliest_in(&r, region)), reset];
            let Some(held) = cut_region(region, cuts) else { continue };
            for read in &m.reads {
                let p = read.start;
                // strictly after the move, strictly before the cutoff
                if key(&p) > key(&move_span.end) && key(&p) < key(&held.end) {
                    out.push((m.spelling.clone(), *read));
                }
            }
        }
        out
    }

    /// Member accesses whose typed operator disagrees with their
    /// receiver's pointer depth — the single-level `.`↔`->` mismatches with a
    /// token-swap fix. DEEP receivers (`Box**`) fall to the peel partition
    /// (`member_op_deep_accesses`), not here.
    pub fn member_op_mismatches(&self) -> Vec<MemberOpMismatch> {
        let mut out = Vec::new();
        self.for_each_member_access(|_recv, typed, op_span, stack| {
            let Some(expected) = expected_member_op(stack) else {
                return; // DEEP — a wrap, not a swap; `member_op_deep_accesses` owns it
            };
            if typed != expected {
                out.push(MemberOpMismatch { op_span, typed, expected });
            }
        });
        out
    }

    /// Member accesses whose receiver is too deeply indirected for any single
    /// `.`/`->` token — the DEEP partition `member_op_mismatches` skips. Each
    /// carries the peeled receiver spelling (`(*pp)`) for a show-only hint (no
    /// auto-fix: the rewrite is an expression wrap, not a token swap).
    pub fn member_op_deep_accesses(&self) -> Vec<MemberOpPeel> {
        let mut out = Vec::new();
        self.for_each_member_access(|recv, _typed, op_span, stack| {
            if let Some((wrap, depth)) = deref_peel(stack, recv) {
                out.push(MemberOpPeel { op_span, wrap, depth });
            }
        });
        out
    }

    /// Shared walk over member-access refs carrying a `member_op` (a
    /// simple-variable receiver) joined with that receiver's `deref_stack`.
    /// Both op-DX queries project this — one ref scan, one join site.
    fn for_each_member_access(
        &self,
        mut f: impl FnMut(&str, MemberOp, Span, &[DerefStep]),
    ) {
        for r in self.refs() {
            let Some(site) = r.member_site() else { continue };
            let (Some(span), Some((typed, op_span))) = (site.invocant_span, site.member_op) else {
                continue;
            };
            let recv = site.invocant.text();
            let Some(stack) = self.var_deref_stack_at(recv, span.start) else {
                continue;
            };
            f(recv, *typed, *op_span, stack);
        }
    }

    /// Raw place+InferredType lookup — returns the latest witness on the
    /// binding `var_name` names at `point`, before `point`, with no framework rules,
    /// no branch fold, no narrowing.
    ///
    /// **NOT the canonical type query — test-only** (`#[cfg(test)]`
    /// enforces it; `layering_tests::inferred_type_has_no_production_caller`
    /// documents it). Use `inferred_type_via_bag` for any consumer that
    /// wants the answer the rest of the LSP uses; this exists solely for
    /// tests that assert on raw seed state.
    #[cfg(test)]
    pub fn inferred_type(&self, var_name: &str, point: Point) -> Option<&InferredType> {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let scope = self.scope_at(point)?;
        let place = Place::variable(self.variable_binding_of(var_name, point, scope).0);
        let mut best: Option<(&InferredType, Point)> = None;
        for w in self.witnesses.iter_attachment(&WitnessAttachment::Place(Box::new(place))) {
            if w.span.start > point { continue; }
            let WitnessPayload::InferredType(t) = &w.payload else { continue };
            if best.is_none() || w.span.start > best.unwrap().1 {
                best = Some((t, w.span.start));
            }
        }
        best.map(|(t, _)| t)
    }

    /// Test-only: a variable's type at a position with no index, so a
    /// chain through another file stops at the file's edge. Production
    /// asks `inferred_type_via_bag_ctx` with the index it holds
    /// (`layering_tests::type_queries_take_the_askers_index`).
    #[cfg(test)]
    pub fn inferred_type_via_bag(&self, var_name: &str, point: Point) -> Option<InferredType> {
        self.inferred_type_via_bag_ctx(var_name, ReadPoint::position(point), None)
    }

    /// The registry-query context over this analysis. Every bag query
    /// threads the same field set; build it here so adding a field is one
    /// edit, not one per call site.
    pub(crate) fn bag_context<'a>(
        &'a self,
        module_index: Option<&'a dyn CrossFileLookup>,
    ) -> crate::model::witnesses::BagContext<'a> {
        self.bag_context_reading(crate::model::witnesses::IndexReads::new(module_index))
    }

    /// This file's context, reading the index through `index`.
    pub(crate) fn bag_context_reading<'a>(
        &'a self,
        index: crate::model::witnesses::IndexReads<'a>,
    ) -> crate::model::witnesses::BagContext<'a> {
        crate::model::witnesses::BagContext {
            file: self.origin(),
            scopes: &self.scopes,
            symbols: self.symbols(),
            package_framework: &self.packages,
            imports: &self.imports,
            index,
            package_parents: &self.packages,
            app_surface_consumers: &self.plugin.app_surface_consumers,
            lattice: crate::model::conventions::lattice_for(&self.language),

            member_spaces: crate::model::conventions::member_spaces_for(&self.language),

            iteration: &crate::model::conventions::conventions_of(&self.language).iteration,
        }
    }

    /// What the variable `var_name` holds at `point`, with a `ModuleIndex`
    /// so a variable whose value is a cross-file method chain (`my $x =
    /// Foo->new->bar`) resolves — the chase keeps the index when it crosses
    /// the `Variable` edge instead of dead-ending. Pass the index from
    /// query-time callers (hover/completion).
    pub fn inferred_type_via_bag_ctx(
        &self,
        var_name: &str,
        point: ReadPoint,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        self.variable_type_reading(var_name, point, module_index, Reads::Whole)
    }

    /// `inferred_type_via_bag_ctx` for a reader that reads `reads` of it.
    pub(crate) fn variable_type_reading(
        &self,
        var_name: &str,
        point: ReadPoint,
        module_index: Option<&dyn CrossFileLookup>,
        reads: Reads,
    ) -> Option<InferredType> {
        let scope = self.scope_at(point.at)?;
        let place = Place::variable(self.variable_binding_of(var_name, point.at, scope).0);
        self.place_type_reading(&place, point, module_index, reads)
    }

    /// What `place` holds at `point`: the narrowings and use evidence its
    /// regions carry there.
    pub fn place_type_at(
        &self,
        place: &Place,
        point: ReadPoint,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        self.place_type_reading(place, point, module_index, Reads::Whole)
    }

    /// `place_type_at` for a reader that reads `reads` of it.
    pub(crate) fn place_type_reading(
        &self,
        place: &Place,
        point: ReadPoint,
        module_index: Option<&dyn CrossFileLookup>,
        reads: Reads,
    ) -> Option<InferredType> {
        // A point outside every scope reads nothing.
        self.scope_at(point.at)?;
        crate::model::witnesses::query_place_type(&self.witnesses, &self.bag_context(module_index), place, point, reads)
    }

    /// Where a read of the node at `span` asks: the read point of the ref
    /// recorded exactly there. `None` for text the build never saw.
    pub fn read_at(&self, span: Span) -> Option<ReadPoint> {
        self.ref_at(span.start).filter(|r| r.span == span).map(Ref::read_point)
    }

    /// What a narrowing subject holds at `point`, each method invocant left
    /// as the object a caller will pass (`query_place_value`).
    pub fn subject_value_at(
        &self,
        subject: &Place,
        point: ReadPoint,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        self.scope_at(point.at)?;
        crate::model::witnesses::query_place_value(&self.witnesses, &self.bag_context(module_index), subject, point, Reads::Whole)
    }

    /// What a narrowing subject holds at `point`.
    pub fn subject_type_at(
        &self,
        subject: &Place,
        point: ReadPoint,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        self.place_type_at(subject, point, module_index)
    }

    /// Resolve the inferred return type of a method call by its ref index
    /// (into `refs`). Reads the `Expression(refidx)` witnesses seeded by
    /// the builder; `module_index` lets cross-file `Member` edges
    /// (e.g. `$r->get(...)` where `get` lives in `Mojolicious::Routes`)
    /// chase through the registry's recursive walker.
    ///
    /// This is the piece that makes `$r->get('/x')->to(...)` fold across
    /// chain hops without needing an intermediate variable.
    #[allow(dead_code)] // documented type-query entry point; CLAUDE.md
    pub fn method_call_return_type_via_bag(
        &self,
        ref_idx: usize,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        self.method_call_return_reading(ref_idx, module_index, Reads::Whole)
    }

    /// `method_call_return_type_via_bag` for a reader that reads `reads`
    /// of it. The receiver it threads is a value the call reads whole.
    fn method_call_return_reading(
        &self,
        ref_idx: usize,
        module_index: Option<&dyn CrossFileLookup>,
        reads: Reads,
    ) -> Option<InferredType> {
        // Occurs check + stack-scoped memo for the mutual recursion with
        // `expr_type_at_span` (the receiver chase re-enters it). A call
        // ref already on the stack is a cross-file return-type cycle →
        // answer None; one resolved earlier in this outermost query is
        // reused (see `expr_type_at_span` for the exponential rationale).
        let node = ResolveNode::MethodCall(self as *const Self as usize, ref_idx, reads);
        if let Some(hit) = ResolveGuard::memo_get(&node) {
            return hit;
        }
        let Some(guard) = ResolveGuard::enter(node) else {
            return None;
        };
        let result = crate::model::stack::with_stack_headroom(|| {
            self.method_call_return_type_via_bag_uncached(ref_idx, module_index, reads)
        });
        guard.store(result.clone());
        result
    }

    fn method_call_return_type_via_bag_uncached(
        &self,
        ref_idx: usize,
        module_index: Option<&dyn CrossFileLookup>,
        reads: Reads,
    ) -> Option<InferredType> {
        use crate::model::witnesses::{
            ReducedValue, ReducerQuery, ReducerRegistry,
            WitnessAttachment,
        };

        // The call's value enters at its `Expr`, where brand overlays sit.
        let att = WitnessAttachment::Expr(self.refs[ref_idx].span);
        let reg = ReducerRegistry::with_defaults();
        let ctx = self.bag_context(module_index);
        // Thread the receiver's resolved type so a receiver-relative
        // return (`Operator(RowOf(Receiver))` — DBIC `find`/`search`)
        // projects at query time. The receiver lives at the call ref's
        // `invocant_span`; resolve it tree-free via `expr_type_at_span`
        // (recurses through inner chain hops). This is what lets a
        // chained-method-return invocant — `$rs->find(1)->name`, where
        // `->name`'s receiver is the `find` call, not a variable — type
        // `find`'s return as the Row class without an intermediate var.
        let own_span = self.refs[ref_idx].span;
        let receiver = if let RefKind::MethodCall { invocant_span: Some(span), .. } =
            &self.refs[ref_idx].kind
        {
            // Only chase a receiver whose span is STRICTLY inside the
            // call's own span — a genuine inner chain hop. Equal-or-wider
            // spans (degenerate overlapping refs route branding can emit)
            // would recurse back onto this same call; skipping them keeps
            // the receiver `None` (build-time chain typing already pinned
            // those via `bag_query_call`).
            let strictly_inside = (span.start.row, span.start.column)
                >= (own_span.start.row, own_span.start.column)
                && (span.end.row, span.end.column) <= (own_span.end.row, own_span.end.column)
                && *span != own_span;
            if strictly_inside {
                self.expr_type_at_span(*span, module_index)
            } else {
                None
            }
        } else {
            None
        };
        let q = ReducerQuery::new(&att, Some(&ctx))
            .with_receiver(receiver.clone())
            .with_args(crate::model::witnesses::CallArgs::passed(Vec::new(), None));
        let primary = match reg.query_reading(&self.witnesses, &q, reads) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::FactMap(_) | ReducedValue::Effects(_) | ReducedValue::None => None,
        };
        // Fallback for a chain receiver whose class the BUILDER couldn't
        // pin (so `emit_method_call_return_edges` never emitted the
        // `Expression → Edge(Member{package, method})` for this
        // call): resolve the method's return via the receiver's class at
        // QUERY time. This is what lets a receiver-relative projection
        // — `$rs->search({...})->first` (RowOf on the fluent-search
        // result, class only known once the fluent chain resolves) —
        // type the row without an intermediate variable. Only fires when
        // the primary Expression query is empty AND the receiver's class
        // is known, so ordinary calls (whose build edge already answered)
        // are untouched.
        let resolved = primary.or_else(|| {
            let class = receiver.as_ref()?.class_name()?.to_string();
            let method = crate::model::conventions::MethodToken::parse(
                &self.refs[ref_idx].target_name,
            )
            .name()
            .to_string();
            let arity = self.refs[ref_idx].arg_count.map(|c| c as u32);
            let moc = WitnessAttachment::returns_of(class, method);
            let mq = ReducerQuery::new(&moc, Some(&ctx))
                .with_arity(arity)
                .with_receiver(receiver);
            match reg.query_reading(&self.witnesses, &mq, reads) {
                ReducedValue::Type(t) => Some(t),
                ReducedValue::FactMap(_) | ReducedValue::Effects(_) | ReducedValue::None => None,
            }
        });
        resolved.map(|t| {
            // If the return is FirstParam, surface it as the ClassName of
            // the enclosing package — callers chain against a concrete
            // class, not a role.
            if let InferredType::FirstParam { package } = t {
                InferredType::ClassName(package)
            } else {
                t
            }
        })
    }

    /// Registry query against `Expr(span)` — the bag attachment the
    /// builder seeds at every meaningful expression node (literals,
    /// variable reads, method-call invocants, ternaries). `module_index` lets a
    /// recorded `Edge` (e.g. a method-call invocant pointing at an
    /// `Expression(refidx)`) chase cross-file.
    fn bag_query_expr_span(
        &self,
        span: Span,
        module_index: Option<&dyn CrossFileLookup>,
        reads: Reads,
    ) -> Option<InferredType> {
        use crate::model::witnesses::{
            ReducedValue, ReducerQuery, ReducerRegistry,
            WitnessAttachment,
        };
        let att = WitnessAttachment::Expr(span);
        let reg = ReducerRegistry::with_defaults();
        let ctx = self.bag_context(module_index);
        let q = ReducerQuery::new(&att, Some(&ctx));
        match reg.query_reading(&self.witnesses, &q, reads) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::FactMap(_) | ReducedValue::Effects(_) | ReducedValue::None => None,
        }
    }

    /// The value of plugin `ns`'s `key` mark on the value at `span`: the
    /// one reader of a mark (`docs/adr/brands.md`), at query time because
    /// the mark may ride in from another file.
    pub fn mark_at(
        &self,
        span: Span,
        ns: &str,
        key: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<String> {
        self.expr_type_at_span(span, module_index)?
            .marks()
            .iter()
            .find(|m| m.ns == ns && m.key == key)
            .map(|m| m.value.clone())
    }

    /// The type of the expression occupying `span`, resolved tree-free
    /// from the bag. This is the single query-time entry that
    /// `resolve_receiver` and `resolve_expression_type` both
    /// route through: structure was discovered once in the builder
    /// (recorded as `Expr(span)` witnesses + the `Expression(refidx)`
    /// call axis), and every consumer reads it back by span.
    ///
    /// Resolution order:
    /// 1. A call ref starting at and contained in `span` (chain /
    ///    function-call receiver) — its bag-resolved return type. This
    ///    arm re-derives at enrichment, so cross-file chain receivers
    ///    whose class only becomes known once other modules load still
    ///    resolve here.
    /// 2. The `Expr(span)` witness the builder recorded for the
    ///    expression (variable reads via `Edge(Variable)`, `$arr[N]`
    ///    projections, ternaries, literals).
    pub fn expr_type_at_span(
        &self,
        span: Span,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        self.expr_type_reading(span, module_index, Reads::Whole)
    }

    /// `expr_type_at_span` for a reader that reads `reads` of it.
    pub(crate) fn expr_type_reading(
        &self,
        span: Span,
        module_index: Option<&dyn CrossFileLookup>,
        reads: Reads,
    ) -> Option<InferredType> {
        // Occurs check + stack-scoped memo for the `expr_type_at_span` ⇄
        // `method_call_return_type_via_bag` mutual recursion. A span
        // already on the stack is a return-type cycle (A::foo's return
        // depends on B->bar whose return depends on A->foo) → answer
        // None; a span resolved earlier in this same outermost query is
        // reused rather than recomputed (the graph is a dense DAG in mojo,
        // so recomputation is exponential without the memo).
        let node = ResolveNode::Expr(self as *const Self as usize, span, reads);
        if let Some(hit) = ResolveGuard::memo_get(&node) {
            return hit;
        }
        let Some(guard) = ResolveGuard::enter(node) else {
            return None;
        };
        let result = crate::model::stack::with_stack_headroom(|| {
            self.expr_type_at_span_uncached(span, module_index, reads)
        });
        guard.store(result.clone());
        result
    }

    fn expr_type_at_span_uncached(
        &self,
        span: Span,
        module_index: Option<&dyn CrossFileLookup>,
        reads: Reads,
    ) -> Option<InferredType> {
        // A value declared ON the expression by a plugin (`app(Foo::class)`
        // IS a Foo) outranks the callee-return derivation below — the
        // witness priority axis, never a source-name branch.
        if self
            .witnesses
            .for_attachment(&crate::model::witnesses::WitnessAttachment::Expr(span))
            .iter()
            .any(|w| w.source.is_override())
        {
            if let Some(t) = self.bag_query_expr_span(span, module_index, reads) {
                return Some(t);
            }
        }
        // A call whose span IS this expression — its return type. The
        // exact-span match is what distinguishes "the value of
        // `$f->get_bar()->get_name()`" (the outer call's return) from
        // "the inner receiver `$f->get_bar()`" (which has its own,
        // narrower span).
        // A call that cannot come back has no return to look up, whichever
        // call arm below would read one.
        if !self.refs.calls_starting_at(span.start).is_empty() {
            let ctx = self.bag_context(module_index);
            let ends = crate::model::witnesses::query_expr_ends(
                &self.witnesses,
                &crate::model::witnesses::WitnessAttachment::Expr(span),
                Some(&ctx),
            );
            if !ends.completes() {
                return Some(InferredType::Never);
            }
        }
        if let Some((recv_idx, kind)) =
            self.refs.call_spanning(span).map(|i| (i, self.resolved_kind(&self.refs[i], module_index)))
        {
            match kind {
                RefKind::MethodCall { .. } => {
                    if let Some(t) =
                        self.method_call_return_reading(recv_idx, module_index, reads)
                    {
                        return Some(t);
                    }
                }
                RefKind::FunctionCall { .. } => {
                    if let Some(t) = self.call_return_type_at(
                        &self.refs[recv_idx].target_name,
                        self.refs[recv_idx].span.start,
                        self.refs[recv_idx].arg_count.unwrap_or(0) as u32,
                        module_index,
                    ) {
                        return Some(t);
                    }
                }
                _ => {}
            }
        }
        // Pack member-access chain: the queried span is `recv.member` /
        // `recv.member(...)` — a receiver expression whose value is the
        // member's. A pack member ref spans ONLY the member token
        // (`r.span == method_name_span`, the structural discriminator —
        // a Perl MethodCall ref spans the whole call and never matches),
        // so the exact-span arm above can't see it. Pick the RIGHTMOST
        // member ref whose invocant opens this span and whose token ends
        // inside it (the chain's last hop), type the receiver recursively
        // (strictly narrower span, bounded), and resolve the member's
        // value on it — methods through `Member` with the receiver
        // threaded (`ParamOf` substitutes), fields through the declared
        // type with params substituted.
        if let Some((inv, r)) = self
            .refs
            .member_hops_at(span.start)
            .iter()
            .map(|&i| &self.refs[i])
            .filter_map(|r| {
                let site = r.member_site()?;
                let inv = site.invocant_span?;
                let name_span = site.name_span;
                // The index holds member-token refs opening at `span.start`.
                if name_span.end > span.end || inv.end >= name_span.start {
                    return None;
                }
                Some((inv, r, name_span.start))
            })
            .max_by_key(|(_, _, mstart)| (mstart.row, mstart.column))
            .map(|(inv, r, _)| (inv, r))
        {
            if let Some(recv_ty) = self.expr_type_at_span(inv, module_index) {
                let member = r.unqualified_target_name(self.names());
                // The ref's kind picks the rung: a value read never means
                // the method, a call never the field.
                let t = match &r.kind {
                    RefKind::FieldAccess { .. } => {
                        self.field_value_type(&recv_ty, member, module_index, MemberKind::of_ref(&r.kind)?)
                    }
                    _ => self.member_value_type(&recv_ty, member, module_index, None),
                };
                if let Some(t) = t {
                    return Some(t);
                }
            }
        }
        // Call-expression chain root (`make_widget().next()`, and a ctor call
        // on a temporary `Box().getInner()` falls out the same way — both are
        // plain `call_expression`s, not member accesses, so the pack
        // member-chain arm above never sees them as a receiver). The queried
        // span here is the INVOCANT'S full extent (callee + parens/args,
        // handed in by the member-chain arm's own recursion); the call's ref
        // only spans the callee token — same start, narrower end. Feeds the
        // call's own return into the chain exactly like a variable's type
        // does.
        if let Some((recv_idx, kind)) = self
            .refs
            .calls_starting_at(span.start)
            .iter()
            .copied()
            .filter(|&i| self.refs[i].span.end <= span.end)
            // The lowest index: the first such call in ref order.
            .min()
            .map(|i| (i, self.resolved_kind(&self.refs[i], module_index)))
        {
            match kind {
                RefKind::MethodCall { .. } => {
                    if let Some(t) =
                        self.method_call_return_reading(recv_idx, module_index, reads)
                    {
                        return Some(t);
                    }
                }
                RefKind::FunctionCall { .. } => {
                    // Call-root chain arm: feed the call's real written arg
                    // count so an arity-discriminated overload types by the
                    // args actually passed, not a hardcoded 0.
                    if let Some(t) = self.call_return_type_at(
                        &self.refs[recv_idx].target_name,
                        self.refs[recv_idx].span.start,
                        self.refs[recv_idx].arg_count.unwrap_or(0) as u32,
                        module_index,
                    ) {
                        return Some(t);
                    }
                }
                _ => {}
            }
        }
        self.bag_query_expr_span(span, module_index, reads)
    }

    /// Resolve a sub's return type at a call site given the caller's arg
    /// count. Queries the arity-dispatch reducer; if no arity fact
    /// exists, falls back to `sub_return_type` (declared /
    /// inferred-from-returns).
    ///
    /// `arity` is the number of *additional* args passed after the
    /// invocant on methods (or simply the arg count for plain subs).
    #[cfg(test)]
    pub fn sub_return_type_at_arity(
        &self,
        sub_name: &str,
        arity: Option<u32>,
    ) -> Option<InferredType> {
        self.sub_return_type_at_arity_ctx(sub_name, arity, None)
    }

    /// Index-threaded sibling of `sub_return_type_at_arity`. A free-function
    /// call whose callee's prototype lives in an INCLUDED header carries no
    /// local symbol and no Perl export edge; its return type crosses the file
    /// boundary only through `query_sub_return_type`'s include-closure arm,
    /// which needs the index. `expr_type_at_span`'s call arms route here so a
    /// pack `makeGadget()->field` types its receiver cross-file.
    pub fn sub_return_type_at_arity_ctx(
        &self,
        sub_name: &str,
        arity: Option<u32>,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        let ctx = self.bag_context(module_index);
        crate::model::witnesses::query_sub_return_type(
            &self.witnesses,
            self.symbols.as_slice(),
            sub_name,
            None,
            arity,
            None,
            Some(&ctx),
        )
    }

    /// What a call written `name` at `at` returns: the sub its package has
    /// the name from (`Callee::Bare`), as `sub_return_type_at_arity_ctx`
    /// answers it for a name alone.
    pub(crate) fn call_return_type_at(
        &self,
        name: &str,
        at: Point,
        arity: u32,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        let ctx = self.bag_context(module_index);
        let (qualifier, bare) = split_qualified(name, self.names());
        // Only a language with a root package binds imports to a package.
        let written_in = qualifier.or_else(|| self.names().root_package.is_some().then(|| self.import_scope_at(at).package()));
        crate::model::witnesses::query_sub_return_type(
            &self.witnesses,
            self.symbols.as_slice(),
            bare,
            written_in,
            Some(arity),
            None,
            Some(&ctx),
        )
    }

    /// List hash keys that have been written to on instances of `class`.
    /// Powers dynamic-key completion: `$self->{` completes
    /// with both `has`-declared keys and keys observed as write
    /// targets across the class's methods.
    #[allow(dead_code)] // documented type-query entry point; CLAUDE.md
    pub fn mutated_keys_on_class(&self, class: &str, module_index: Option<&dyn CrossFileLookup>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for r in self.refs.iter().filter(|r| r.access.is_write() && matches!(r.kind, RefKind::HashKeyAccess { .. })) {
            let matches_class = self.key_owner(r, module_index).any(|o| match o {
                HashKeyOwner::Class(c) => c == class,
                HashKeyOwner::Sub { package: Some(p), .. } => p == class,
                _ => false,
            });
            if matches_class && !out.contains(&r.target_name) {
                out.push(r.target_name.clone());
            }
        }
        out
    }

    /// True when a closed literal shape on the variable `var_text` names at
    /// `at` is its whole story in this file: that variable (not every one
    /// spelled the same) is a lexical, and is never reassigned. A package
    /// variable never is: other files write it (Webmin's `%config` is
    /// filled by `init_config` in another file), so its keys are open. Key
    /// writes AND escapes are not gate clauses — both are modeled on
    /// the shape itself by the mutation-extension pass (writes extend
    /// or open; an escape is an open-switching write at the escape
    /// span, so reads before it keep their closed shape). The one
    /// remaining clause is the trust-gate stand-in for the unmodeled
    /// conditional-reassignment disagreement
    /// (docs/adr/structural-shapes.md); the unknown-hash-key
    /// diagnostic only fires behind it.
    pub fn closed_shape_is_whole_story(&self, var_text: &str, at: Point) -> bool {
        let Some(id) = self.variable_binding(var_text, at) else {
            // Unbound only when an `our` of another package is in view:
            // still a package variable.
            return false;
        };
        let package_variable = matches!(
            self.symbols[id.0 as usize].detail,
            SymbolDetail::Variable { decl_kind, .. } if decl_kind.is_package_variable()
        );
        !package_variable && !self.reassigned_vars.contains(&id)
    }

    /// What a use of the variable `name` written at `at` names, by the
    /// binders' rule (`variable_use`) over the declarations the analysis
    /// holds.
    fn variable_use_at(&self, name: &str, at: Point) -> Option<VariableUse> {
        Some(self.variable_use_in(name, at, self.scope_at(at)?))
    }

    /// The variable a use of `name` written at `at` binds to — the
    /// binders' rule (`variable_use`) asked by name, so it agrees with the
    /// binding on every ref of that spelling there.
    pub fn variable_binding(&self, name: &str, at: Point) -> Option<SymbolId> {
        match self.variable_use_at(name, at)? {
            VariableUse::Declared(id) => Some(id),
            VariableUse::GatedOur => None,
            VariableUse::Global { package, name } => {
                // A declared global wins over the one minted from uses, as
                // it does in the binder.
                let global = |minted: bool| {
                    self.symbols.iter().find(|s| {
                        s.name == name
                            && s.package.as_deref().unwrap_or("main") == package
                            && match s.detail {
                                SymbolDetail::Variable { decl_kind: DeclKind::Our | DeclKind::PackageWide, .. } => !minted,
                                SymbolDetail::Variable { decl_kind: DeclKind::Implicit | DeclKind::Mention, .. } => minted,
                                _ => false,
                            }
                    })
                };
                global(false).or_else(|| global(true)).map(|s| s.id)
            }
        }
    }

    /// What `name`, used at `at` in `scope`, binds to, and the scope that
    /// binding lives in: the builder's `binding_of` by the same rule
    /// (`variable_use`).
    pub(crate) fn variable_binding_of(&self, name: &str, at: Point, scope: ScopeId) -> (Binding, ScopeId) {
        // `@_` cannot be declared; a symbol for it is a mention.
        if crate::model::conventions::is_argument_array(name) {
            return unbound_variable(&self.scopes, name, self.package_at(at).unwrap_or("main"), scope);
        }
        // A fact made in the scope declaring the name is that binding's,
        // wherever in the scope it sits: a member's declared type spans its
        // class from the class's start.
        let mut declared = self.symbols.declared_directly_in(scope).iter().map(|sid| &self.symbols[sid.0 as usize]).filter(|s| {
            s.name == name
                && matches!(s.kind, SymKind::Variable | SymKind::Field)
                && !super::NameTable::Constant.holds(s)
                && !matches!(&s.detail, SymbolDetail::Variable { decl_kind, .. } if decl_kind.is_package_variable())
        });
        // A use inside a declaring statement reads what the declaration
        // shadows, so it binds further out.
        if let Some(first) = declared.next() {
            let mut shadowed = false;
            let mut hit = None;
            for s in std::iter::once(first).chain(declared) {
                let view = s.in_view();
                if view.at(at) {
                    hit = Some(s);
                } else if view.from <= at {
                    shadowed = true;
                }
            }
            match hit {
                Some(sym) => return (Binding::Lexical(self.binding_symbol(sym.id)), scope),
                None if !shadowed => return (Binding::Lexical(self.binding_symbol(first.id)), scope),
                None => {}
            }
        }
        let use_pkg = self.package_at(at).unwrap_or("main");
        match self.variable_use_in(name, at, scope) {
            VariableUse::Declared(id) => {
                let sym = &self.symbols[id.0 as usize];
                match &sym.detail {
                    SymbolDetail::Variable { decl_kind, .. } if decl_kind.is_package_global() => (
                        Binding::Package(sym.package.as_deref().unwrap_or("main").to_string(), name.to_string()),
                        outermost_scope(&self.scopes, scope),
                    ),
                    _ => (Binding::Lexical(self.binding_symbol(id)), sym.scope),
                }
            }
            VariableUse::Global { package, name } => unbound_variable(&self.scopes, &name, &package, scope),
            VariableUse::GatedOur => unbound_variable(&self.scopes, name, use_pkg, scope),
        }
    }

    /// The name a binding was declared or written with, and the scope it
    /// lives in.
    pub fn binding_label<'a>(&'a self, binding: &'a Binding) -> (&'a str, ScopeId) {
        match binding {
            Binding::Lexical(sid) | Binding::Receiver(sid) => {
                let s = &self.symbols[sid.0 as usize];
                (&s.name, s.scope)
            }
            Binding::Package(_, name) => (name, ScopeId(0)),
            Binding::Arguments(callable) => (crate::model::conventions::ARGUMENT_ARRAY, *callable),
        }
    }

    /// Every FlowEdge target as a write of the whole variable it binds:
    /// what cuts a fact about that variable short.
    pub(crate) fn rebind_index(&self) -> PlaceDisturbanceIndex {
        self.rebind_index_with(&[])
    }

    /// `rebind_index`, with the writes laid on stored variables
    /// (`lay_untraced_writes`) among the rebinds.
    pub(crate) fn rebind_index_with(&self, untraced: &[super::UntracedWrite]) -> PlaceDisturbanceIndex {
        let mut idx = PlaceDisturbanceIndex::default();
        for fe in &self.flow_edges {
            let (binding, _) = self.variable_binding_of(&fe.target_name, fe.target_at, fe.target_scope);
            idx.add(fe.target_at, Access::Write, Place::variable(binding));
        }
        for w in untraced {
            idx.add(w.lands, Access::Write, w.place.clone());
        }
        idx.seal();
        idx
    }

    /// The variables `scope` itself declares.
    pub fn variables_declared_in(&self, scope: ScopeId) -> impl Iterator<Item = SymbolId> + '_ {
        self.symbols
            .declared_directly_in(scope)
            .iter()
            .copied()
            .filter(|&v| matches!(self.symbols[v.0 as usize].kind, SymKind::Variable))
    }

    /// What the declaration `sym` holds at `point`: its own binding's
    /// value, never that of another declaration spelled like it.
    pub fn declared_value_type(
        &self,
        sym: SymbolId,
        point: Point,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        self.subject_type_at(&self.declared_place(sym), ReadPoint::position(point), module_index)
    }

    /// The type parameter `param` is DECLARED to take: its declaration's
    /// bound, read where the call binds it (`ParamInfo::binding_site`), so
    /// no write in the body moves it. `None` when no declaration bounds it.
    ///
    /// TODO(pack-params): pack languages mint no `ParamInfo` yet, so their
    /// signatures reach no consumer of this; a pack that mints them states
    /// the binding site at the parameter's name token.
    pub fn param_declared_type(
        &self,
        param: &ParamInfo,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        let at = param.binding_site?;
        let sym = self.symbols_named(&param.name).iter().copied().find(|&sid| {
            let s = &self.symbols[sid.0 as usize];
            s.kind == SymKind::Variable && s.selection_span.start == at
        })?;
        let att = crate::model::witnesses::WitnessAttachment::Place(Box::new(self.declared_place(sym)));
        crate::model::witnesses::query_declared_bound(&self.witnesses, &self.bag_context(module_index), &att)
    }

    /// The place the variable or member `sym` declares.
    pub fn declared_place(&self, sym: SymbolId) -> Place {
        Place::variable(Binding::Lexical(self.binding_symbol(sym)))
    }

    /// The one symbol a binding is named by. A token that declares two
    /// symbols in one scope (python's class-body binding: the member and
    /// the name the body reads, `Symbol::declared_with`) binds one value.
    /// A parameter's key is the name a call passes it by, no binding.
    fn binding_symbol(&self, id: SymbolId) -> SymbolId {
        let sym = &self.symbols[id.0 as usize];
        if sym.kind == SymKind::HashKeyDef {
            return id;
        }
        self.declared_together(sym)
            .filter(|t| t.scope == sym.scope && t.kind != SymKind::HashKeyDef)
            .fold(id, |at, t| at.min(t.id))
    }

    /// Key every variable fact in the bag to the place its name binds to
    /// (`bind_variable_witness`), for an analysis whose facts were minted
    /// against the scope they were made in.
    pub(crate) fn bind_variable_witnesses(&mut self) {
        let mut bag = std::mem::take(&mut self.witnesses);
        bag.rewrite(|w| bind_variable_witness(w, &self.scopes, |n, at, sc| self.variable_binding_of(n, at, sc)));
        self.witnesses = bag;
    }

    /// Bind facts that hold over a region to their places, each cut at the
    /// first rebind of its binding inside the region; one rebound before
    /// its region opens holds nowhere.
    pub(crate) fn bind_variable_regions(&mut self, facts: Vec<crate::model::witnesses::Witness>, untraced: &[super::UntracedWrite]) {
        use crate::model::witnesses::WitnessAttachment;
        if facts.is_empty() {
            return;
        }
        let rebinds = self.rebind_index_with(untraced);
        let mut held = Vec::with_capacity(facts.len());
        for mut w in facts {
            bind_variable_witness(&mut w, &self.scopes, |n, at, sc| self.variable_binding_of(n, at, sc));
            let place = match &w.attachment {
                WitnessAttachment::Uses(of) => &**of,
                a => a,
            };
            let cut = match place {
                WitnessAttachment::Place(p) => rebinds.earliest_in(p, w.span),
                _ => None,
            };
            let Some(span) = cut_region(w.span, [cut]) else { continue };
            w.span = span;
            held.push(w);
        }
        for w in held {
            self.witnesses.push(w);
        }
    }

    fn variable_use_in(&self, name: &str, at: Point, scope: ScopeId) -> VariableUse {
        let chain = variable_lookup_chain(&self.scopes, scope, name);
        variable_use(name, at, chain, self.package_at(at), self.names(), |scope| {
            self.symbols.declared_directly_in(scope).iter().map(|sid| &self.symbols[sid.0 as usize]).filter(|s| s.name == name).filter_map(move |s| {
                // A member is in force throughout its class, wherever it is
                // declared — a pack's too, which the ref binders reach
                // through its receiver instead.
                if s.kind == SymKind::Field {
                    let view = InView::from(self.scopes[scope.0 as usize].span.start);
                    return Some(VariableDecl { id: s.id, view, gate: None, scope_wide: false });
                }
                s.variable_decl()
            })
        })
    }

    /// Closed-shape hash-key typo sites: a READ of `$config->{typo}` where
    /// `$config`'s structural literal is CLOSED (no spread, no dynamic key)
    /// and doesn't define the key. Writes are skipped — assigning a new key
    /// extends the shape, it isn't a typo. Open shapes are skipped — the
    /// spread may carry the key. The whole-story gate skips reassigned/
    /// escaped vars (the trust-gate stand-in for the unmodeled lattice
    /// widenings — docs/adr/structural-shapes.md).
    //
    // TODO(dbic-row-deref): warn on `$row->{col}` where `$row` is a DBIC Result
    // class and `col` is a `Bridged` column — a column isn't a hash slot, so the
    // deref is `undef` (meant `$row->col`). Detection seam is here (invocant type
    // → class → `field_projections_named` has a bridged column for the key), but
    // it must gate on NOT-HashRefInflator first (where `$row->{col}` IS valid),
    // which we don't model yet. Spec: docs/adr/narrowing-diagnostics.md (Forward work).
    pub fn closed_shape_key_typos(
        &self,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<KeyTypoSite> {
        let mut out = Vec::new();
        for r in self.refs() {
            let RefKind::HashKeyAccess { ref var_text, .. } = r.kind else { continue };
            // `$config->{k}` (scalar holding a hashref) and `$config{k}`
            // (literal `%config`, canonical var_text) — same model, both
            // spellings.
            if !(var_text.starts_with('$') || var_text.starts_with('%')) {
                continue;
            }
            if r.access.is_write() {
                continue;
            }
            let Some(t) =
                self.inferred_type_via_bag_ctx(var_text, r.read_point(), module_index)
            else {
                continue;
            };
            let Some(known_keys) = t.closed_keys_lacking(&r.target_name) else { continue };
            if !self.closed_shape_is_whole_story(var_text, r.span.start) {
                continue;
            }
            out.push(KeyTypoSite {
                span: r.span,
                key: r.target_name.clone(),
                known_keys,
                spelling: Some(var_text.clone()),
            });
        }
        out
    }

    /// The expression-base spelling of the same typo: `cfg()->{kye}` /
    /// `$obj->get_config->{kye}` — no variable in hand, so the ref walk in
    /// `closed_shape_key_typos` can't see it. The drill's own Projected
    /// witness encodes exactly the (base, key) pair; materialize the base
    /// (the registry chases through call returns, cross-file included) and
    /// apply the same closed-shape check. No whole-story gate: the value is
    /// freshly produced, and the producer's own mutation/escape widening
    /// already rode along on its shape.
    pub fn projected_key_typos(
        &self,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<KeyTypoSite> {
        use crate::model::witnesses::{ProjectionStep, WitnessAttachment, WitnessPayload};
        let mut out = Vec::new();
        let mut seen: std::collections::HashSet<(Span, &str)> = std::collections::HashSet::new();
        for w in self.witnesses.all() {
            let WitnessPayload::Projected {
                base: WitnessAttachment::Expr(base_span),
                step: ProjectionStep::HashKey(ref key),
            } = w.payload
            else {
                continue;
            };
            if !seen.insert((w.span, key.as_str())) {
                continue;
            }
            // A base that is a bare variable read (its Expr attachment
            // edges to a variable) is `closed_shape_key_typos`'s territory —
            // it carries the whole-story gate this walk deliberately
            // doesn't. Materializing it here would bypass the gate
            // (the Compiler.pm conditional-reassignment FP).
            let base_is_variable = self
                .witnesses
                .for_attachment(&WitnessAttachment::Expr(base_span))
                .iter()
                .any(|bw| {
                    matches!(&bw.payload, WitnessPayload::Edge(target) if target.variable_binding().is_some())
                });
            if base_is_variable {
                continue;
            }
            let Some(t) = self.expr_type_at_span(base_span, module_index) else {
                continue;
            };
            let Some(known_keys) = t.closed_keys_lacking(key) else { continue };
            out.push(KeyTypoSite {
                span: w.span,
                key: key.clone(),
                known_keys,
                spelling: None,
            });
        }
        out
    }

    /// Get the return type of a named sub/method (local definitions
    /// only). Routes through the bag — `Symbol(sid)` writeback witness
    /// is the post-field-deletion authority. Returns owned because
    /// the value is synthesized by the reducer, not stored.
    pub fn sub_return_type_local(&self, name: &str) -> Option<InferredType> {
        for sym in &self.symbols {
            if sym.name == name && matches!(sym.kind, SymKind::Sub | SymKind::Method) {
                if let Some(t) = self.symbol_return_type_stated(sym.id, None) {
                    return Some(t);
                }
            }
        }
        None
    }

    /// How a call to this callable ends, as far as this file states
    /// (`docs/adr/cfg-tier.md` §Effects). Nothing stated is the top.
    pub fn symbol_ends(&self, sym_id: SymbolId) -> crate::model::witnesses::Ends {
        let ctx = self.bag_context(None);
        crate::model::witnesses::query_ends(
            &self.witnesses,
            &crate::model::witnesses::WitnessAttachment::SymbolEffects(sym_id),
            Some(&ctx),
        )
    }

    /// How a call to `sym_id` ends as far as this file alone can tell. A
    /// path through a call to a callable defined elsewhere may end any way
    /// that callable's own file decides, so such a path adds every way out.
    /// A call elsewhere can only end the path early, so where no path comes
    /// back with every such call coming back (`die shortmess(@_)`,
    /// `my $m = f(); die $m`), none comes back at all.
    pub fn local_ends(&self, sym_id: SymbolId) -> crate::model::witnesses::Ends {
        crate::util::ghost_stats::timed("effect.local_ends", || self.local_ends_inner(sym_id))
    }
    fn local_ends_inner(&self, sym_id: SymbolId) -> crate::model::witnesses::Ends {
        use crate::model::witnesses::{Callee, WitnessAttachment, WitnessPayload};
        let mut seen: std::collections::HashSet<SymbolId> = std::collections::HashSet::new();
        let mut work = vec![sym_id];
        let mut elsewhere = false;
        while let Some(sid) = work.pop() {
            if !seen.insert(sid) {
                continue;
            }
            for w in self.witnesses.for_attachment(&WitnessAttachment::SymbolEffects(sid)) {
                if let WitnessPayload::Edge(WitnessAttachment::SymbolEffects(s)) = &w.payload {
                    work.push(*s);
                }
                let WitnessPayload::Gated { gates, .. } = &w.payload else { continue };
                for g in gates {
                    for call in self.witnesses.for_attachment(g) {
                        match &call.payload {
                            WitnessPayload::Invoke { callee: Callee::Function { local: Some(s), member_of: None, .. }, .. } => {
                                work.push(*s)
                            }
                            WitnessPayload::Invoke { .. } => elsewhere = true,
                            _ => {}
                        }
                    }
                }
            }
        }
        use crate::model::witnesses::Ends;
        // Whether it writes its arguments is what its own body states:
        // handing `@_` on is itself a write (`record_argument_aliases`), so
        // no callee elsewhere adds one, and the top a body stating nothing
        // about how it ends reads as does not. Read off the symbol, which a
        // copy whose bag is gone still holds.
        let stated = self.symbols().get(sym_id.0 as usize).is_some_and(|s| s.flags.contains(super::SymbolFlags::WRITES_ARGS));
        let ends = self.symbol_ends(sym_id) - Ends::WRITES_ARGS;
        let ends = if stated { ends | Ends::WRITES_ARGS } else { ends };
        match elsewhere {
            false => ends,
            true => ends | Ends::UNWINDS | Ends::EXITS,
        }
    }

    /// Provenance of a symbol's return type, for `--dump-package`: the
    /// source the build recorded (a plugin override, a delegation, a
    /// framework's synthesis), else the return arms' fold when they answer
    /// (read with the index), else `Inferred`.
    pub fn return_type_provenance(&self, sym_id: SymbolId, module_index: Option<&dyn CrossFileLookup>) -> TypeProvenance {
        if let Some(p) = self.type_provenance.get(&sym_id) {
            return p.clone();
        }
        match self.symbol_return_type_via_bag_ctx(sym_id, None, module_index) {
            Some(t) => {
                // An optional return names the `{T, undef}` join behind it.
                let mut evidence = vec!["symbol_bag".to_string()];
                if matches!(t, InferredType::Optional(_)) {
                    evidence.push("optional_join".into());
                }
                TypeProvenance::ReducerFold { reducer: "return_arms".into(), evidence }
            }
            None => TypeProvenance::Inferred,
        }
    }
}

/// Whether `hint` is on at `at` in `scope`: the latest switch of it on the
/// scope chain, innermost first. Every hint is off by default. Over bare
/// scopes, so the builder asks it mid-walk the way a query does after.
pub fn hint_in(scopes: &[Scope], scope: ScopeId, at: Point, hint: LexicalHint) -> bool {
    let mut current = Some(scope);
    while let Some(id) = current {
        let s = &scopes[id.0 as usize];
        if let Some(sw) = s.hints.iter().rev().find(|h| h.hint == hint && h.at <= at) {
            return sw.on;
        }
        current = s.parent;
    }
    false
}

/// Whether an element access in `context` through an undef receiver dies
/// at `at`, rather than autovivifying or yielding undef: a store whose
/// vivification is off dies (perl can't store into nothing), any other
/// access only under `'strict'`.
pub fn vivify_dies_in(scopes: &[Scope], scope: ScopeId, at: Point, context: VivifyContext) -> bool {
    let dies = |access| {
        hint_in(scopes, scope, at, LexicalHint::NoVivify(access))
            && (access == VivifyAccess::Store || hint_in(scopes, scope, at, LexicalHint::VivifyStrict))
    };
    match context {
        VivifyContext::Is(access) => dies(access),
        VivifyContext::FetchOrStore => dies(VivifyAccess::Fetch) && dies(VivifyAccess::Store),
    }
}
