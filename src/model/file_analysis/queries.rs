//! Scope/variable/type query methods: scope walks, bag-routed type lookups,
//! expression typing, member-op diagnostics.

use super::*;
use crate::model::witnesses::{ArgCount, ReadPoint, Reads};

/// The keys of the closed hash `read` gives, where it lacks `key`. Whether it
/// is closed comes first: every keyed read of one value asks that one
/// question, where each asking after its own key walks the value's writes by
/// itself. The other keys' names are read once there is a typo to report.
fn keys_lacking(key: &str, read: impl Fn(Reads) -> Option<InferredType>) -> Option<Vec<String>> {
    if !read(Reads::Top)?.is_closed_hash() {
        return None;
    }
    // Whether the key is there, and nothing of what it holds.
    read(Reads::Under(&[WriteKey::Hash(key.to_string()), WriteKey::Remove]))?.closed_keys_lacking(key)?;
    read(Reads::Keys)?.closed_keys_lacking(key)
}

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
        self.settle_bag(false);
    }

    /// The names this file is loaded as — what an import path completes
    /// to — by its language's `FileIdentity`, given the names it is
    /// registered under. `registered` is the registration's own record,
    /// read from the whole analysis: a resident copy's symbols may be gone.
    pub fn identity_names(&self, registered: &[FiledName]) -> Vec<String> {
        use crate::model::conventions::FileIdentity;
        match crate::model::conventions::conventions_of(&self.language).file_identity {
            FileIdentity::Packages => registered.iter().map(|(name, _)| name.clone()).collect(),
            FileIdentity::Classes => registered.iter().filter(|(_, table)| *table == Some(NameTable::Class)).map(|(name, _)| name.clone()).collect(),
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
        self.refs().every().filter(move |r| {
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
        self.symbols
            .globals(name, package)
            .find(|s| matches!(s.detail, SymbolDetail::Variable { decl_kind: DeclKind::PackageWide, .. }))
    }

    /// The subs written out with a body that never run, each with the next
    /// one of its name written after it: the compiler installs both, and
    /// the last one holds the name. A second definition that says it is
    /// meant (`LexicalHint::RedefinesSubs`) names nothing.
    pub fn subs_defined_again(&self) -> Vec<(&Symbol, &Symbol)> {
        crate::util::ghost_stats::count_by("rows.scopes", self.scopes.len() as u64);
        let mut written: Vec<&Symbol> = self
            .scopes
            .iter()
            .filter(|s| s.kind.is_callable())
            .filter_map(|s| Some(self.symbol(s.owner?)))
            .filter(|s| !s.flags.contains(SymbolFlags::ANONYMOUS) && !matches!(s.detail, SymbolDetail::Sub { lexical: true, .. }))
            .collect();
        written.sort_by_key(|s| (s.package.as_deref(), &s.name, s.span.start));
        written
            .windows(2)
            .map(|two| (two[0], two[1]))
            .filter(|(one, next)| {
                (&one.package, &one.name) == (&next.package, &next.name)
                    && one.flags.contains(SymbolFlags::REPLACED)
                    && !self.hint_at(next.scope, next.selection_span.start, LexicalHint::RedefinesSubs)
            })
            .collect()
    }

    // ---- Query methods ----

    /// Find the innermost scope containing a point.
    pub fn scope_at(&self, point: Point) -> Option<ScopeId> {
        self.scopes.at(point).map(|s| s.id)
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
    /// resolves to is one (`is_receiver`).
    pub fn is_receiver_at(&self, name: &str, point: Point) -> bool {
        self.resolve_variable(name, point).is_some_and(|s| self.is_receiver(s))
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
            crate::util::ghost_stats::count_by("rows.moves", (1 + m.resets.len() + m.reads.len()) as u64);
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
            let straight_line = !self.pack.control_regions.holding(*move_span).any(|g| contains(&scope_span, g));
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
                    if self.pack.param_regions.holding(decl.selection_span).next().is_some() {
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
        for r in self.refs().every() {
            let Some(site) = r.member_site() else { continue };
            let (Some(span), Some((typed, op_span))) = (site.invocant_span, site.member_op) else {
                continue;
            };
            let Some(recv) = site.invocant.as_name() else { continue };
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
            let (WitnessPayload::InferredType(t) | WitnessPayload::OverInvocant(t)) = &w.payload else { continue };
            if best.is_none() || w.span.start > best.unwrap().1 {
                best = Some((t.handed_on(), w.span.start));
            }
        }
        best.map(|(t, _)| t)
    }

    /// Test-only: a variable's type at a position with no index, so a
    /// chain through another file stops at the file's edge. Production
    /// asks `variable_type_whole` with the index it holds
    /// (`layering_tests::type_queries_take_the_askers_index`).
    #[cfg(test)]
    pub fn inferred_type_via_bag(&self, var_name: &str, point: Point) -> Option<InferredType> {
        self.variable_type_whole(var_name, ReadPoint::position(point), None)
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
            asked_in: self.origin(),
            scopes: &self.scopes,
            symbols: self.symbols(),
            pack: &self.pack,
            imports: &self.imports,
            index: index.within(self),
            package_parents: &self.packages,
            rails: &self.plugin.rails,
            containers: &self.containers,
            plugin_code: self.witnesses.code(),
            stands_in: None,
            row_of: None,
            equations: self.equations(),
            lattice: crate::model::conventions::lattice_for(&self.language),

            member_spaces: crate::model::conventions::member_spaces_for(&self.language),

            variable_holds: crate::model::conventions::conventions_of(&self.language).variable_holds,
            iteration: &crate::model::conventions::conventions_of(&self.language).iteration,
        }
    }

    /// What the variable `var_name` holds at `point`, with a `ModuleIndex`
    /// so a variable whose value is a cross-file method chain (`my $x =
    /// Foo->new->bar`) resolves — the chase keeps the index when it crosses
    /// the `Variable` edge instead of dead-ending. Pass the index from
    /// query-time callers (hover/completion).
    ///
    /// Types every slot the value holds: for a reader that shows the value
    /// or goes into its slots. One that asks its class, its keys' names or
    /// whether it is undef asks `variable_top`.
    pub fn variable_type_whole(
        &self,
        var_name: &str,
        point: ReadPoint,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        self.variable_type_reading(var_name, point, module_index, Reads::Whole)
    }

    /// The top of what the variable `var_name` holds at `point`.
    pub fn variable_top(&self, var_name: &str, point: ReadPoint, module_index: Option<&dyn CrossFileLookup>) -> Option<Top> {
        self.variable_type_reading(var_name, point, module_index, Reads::Top).map(Top::of)
    }

    /// Test-only spelling of `variable_type_whole`.
    #[cfg(test)]
    pub fn inferred_type_via_bag_ctx(&self, var_name: &str, point: ReadPoint, module_index: Option<&dyn CrossFileLookup>) -> Option<InferredType> {
        self.variable_type_whole(var_name, point, module_index)
    }

    /// `variable_type_whole` for a reader that reads `reads` of it.
    pub(crate) fn variable_type_reading(
        &self,
        var_name: &str,
        point: ReadPoint,
        module_index: Option<&dyn CrossFileLookup>,
        reads: Reads,
    ) -> Option<InferredType> {
        self.variable_type_entered(var_name, point, module_index, None, reads)
    }

    /// `variable_type_reading` inside a sub that `entered` entered.
    pub(super) fn variable_type_entered(
        &self,
        var_name: &str,
        point: ReadPoint,
        module_index: Option<&dyn CrossFileLookup>,
        entered: Option<&crate::model::witnesses::EnteredBy>,
        reads: Reads,
    ) -> Option<InferredType> {
        let scope = self.scope_at(point.at)?;
        let place = Place::variable(self.variable_binding_of(var_name, point.at, scope).0);
        self.place_type_entered(&place, point, module_index, entered, reads)
    }

    /// What `place` holds at `point`: the narrowings and use evidence its
    /// regions carry there, every slot typed.
    pub fn place_type_whole(
        &self,
        place: &Place,
        point: ReadPoint,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        self.place_type_reading(place, point, module_index, Reads::Whole)
    }

    /// The top of what `place` holds at `point`.
    pub fn place_top(&self, place: &Place, point: ReadPoint, module_index: Option<&dyn CrossFileLookup>) -> Option<Top> {
        self.place_type_reading(place, point, module_index, Reads::Top).map(Top::of)
    }

    /// Test-only spelling of `place_type_whole`.
    #[cfg(test)]
    pub fn place_type_at(&self, place: &Place, point: ReadPoint, module_index: Option<&dyn CrossFileLookup>) -> Option<InferredType> {
        self.place_type_whole(place, point, module_index)
    }

    /// `place_type_whole` for a reader that reads `reads` of it.
    pub(crate) fn place_type_reading(
        &self,
        place: &Place,
        point: ReadPoint,
        module_index: Option<&dyn CrossFileLookup>,
        reads: Reads,
    ) -> Option<InferredType> {
        self.place_type_entered(place, point, module_index, None, reads)
    }

    /// `place_type_reading` inside a sub that `entered` entered.
    pub(super) fn place_type_entered(
        &self,
        place: &Place,
        point: ReadPoint,
        module_index: Option<&dyn CrossFileLookup>,
        entered: Option<&crate::model::witnesses::EnteredBy>,
        reads: Reads,
    ) -> Option<InferredType> {
        // A point outside every scope reads nothing.
        self.scope_at(point.at)?;
        crate::model::witnesses::query_place_type(&self.witnesses, &self.bag_context(module_index), place, point, entered, reads)
    }

    /// Where a read of the node at `span` asks: the read point of the ref
    /// recorded exactly there. `None` for text the build never saw.
    pub fn read_at(&self, span: Span) -> Option<ReadPoint> {
        // Regions nest, so none that starts earlier is narrower.
        let narrowest = self.refs.starting_at(span.start).min_by_key(|r| (inner_first(&r.span), r.is_cursor_companion(&self.pack) as u8));
        narrowest.filter(|r| r.span == span).map(Ref::read_point)
    }

    /// The top of what a narrowing subject holds at `point`, a method's own
    /// invocant left as the object a caller will pass (`query_place_value`).
    pub fn subject_value_top(
        &self,
        subject: &Place,
        point: ReadPoint,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<Top> {
        self.scope_at(point.at)?;
        crate::model::witnesses::query_place_value(&self.witnesses, &self.bag_context(module_index), subject, point, None, Reads::Top).map(Top::of)
    }

    /// The top of the value of the call at `ref_idx`: what `expr_top` answers
    /// at the call's own span.
    #[cfg(test)]
    pub fn call_value_type(
        &self,
        ref_idx: usize,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        self.expr_type_whole(self.refs.get(ref_idx)?.span, module_index)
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
        self.expr_top(span, module_index)?
            .marks()
            .iter()
            .find(|m| m.ns == ns && m.key == key)
            .map(|m| m.value.clone())
    }

    /// The type of the expression occupying `span`, read tree-free: the
    /// `Expr(span)` attachment, which the build publishes for every
    /// expression and which a variable the expression is stored in edges
    /// to. So an expression used directly (`f($x)->m`) and the same one
    /// stored first (`my $y = f($x); $y->m`) are one question. Nothing here
    /// may answer from the shape at `span` instead: a call looked up by its
    /// name has lost its arguments.
    ///
    /// Types every slot the value holds; `expr_top` is for a reader that
    /// goes into none.
    pub fn expr_type_whole(
        &self,
        span: Span,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        self.expr_type_reading(span, module_index, Reads::Whole)
    }

    /// The top of the value of the expression occupying `span`.
    pub fn expr_top(&self, span: Span, module_index: Option<&dyn CrossFileLookup>) -> Option<Top> {
        self.expr_type_reading(span, module_index, Reads::Top).map(Top::of)
    }

    /// The kind of the value of the expression occupying `span`
    /// (`Reads::Kind`), asking for nothing the value holds. None where it may
    /// be undef: a write to a part of it may have made that a container, which
    /// `expr_top` says. A write to a part changes nothing else of a value, and
    /// one that is open stays so.
    pub fn expr_kind(&self, span: Span, module_index: Option<&dyn CrossFileLookup>) -> Option<Top> {
        self.expr_type_reading(span, module_index, Reads::Kind).map(Top::of).filter(|t| !t.may_be_undef())
    }

    /// Test-only spelling of `expr_type_whole`.
    #[cfg(test)]
    pub fn expr_type_at_span(&self, span: Span, module_index: Option<&dyn CrossFileLookup>) -> Option<InferredType> {
        self.expr_type_whole(span, module_index)
    }

    /// `expr_type_whole` for a reader that reads `reads` of it.
    pub(crate) fn expr_type_reading(
        &self,
        span: Span,
        module_index: Option<&dyn CrossFileLookup>,
        reads: Reads,
    ) -> Option<InferredType> {
        self.expr_type_entered(span, module_index, None, reads)
    }

    /// `expr_type_reading` inside a sub that `entered` entered.
    pub(super) fn expr_type_entered(
        &self,
        span: Span,
        module_index: Option<&dyn CrossFileLookup>,
        entered: Option<&crate::model::witnesses::EnteredBy>,
        reads: Reads,
    ) -> Option<InferredType> {
        use crate::model::witnesses::{ReducedValue, ReducerQuery, ReducerRegistry, WitnessAttachment};
        let att = WitnessAttachment::Expr(span);
        let ctx = self.bag_context(module_index);
        let q = ReducerQuery::new(&att, Some(&ctx)).entered_by(&self.witnesses, entered);
        match ReducerRegistry::with_defaults().query_reading(&self.witnesses, &q, reads) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::Effects(_) | ReducedValue::None => None,
        }
    }

    /// Resolve a sub's return type at a call site given the caller's arg
    /// count. Queries the arity-dispatch reducer; if no arity fact
    /// exists, falls back to `sub_return_type` (declared /
    /// inferred-from-returns).
    ///
    /// `arity` is what the sub finds in `@_`: a method's object counts.
    #[cfg(test)]
    pub fn sub_return_type_at_arity(
        &self,
        sub_name: &str,
        arity: Option<u32>,
    ) -> Option<InferredType> {
        self.sub_return_type_at_arity_ctx(sub_name, ArgCount::stated(arity.map(|n| n as usize)), None)
    }

    /// Index-threaded sibling of `sub_return_type_at_arity`. A free-function
    /// call whose callee's prototype lives in an INCLUDED header carries no
    /// local symbol and no Perl export edge; its return type crosses the file
    /// boundary only through `query_sub_return_type`'s include-closure arm,
    /// which needs the index. `expr_type_whole`'s call arms route here so a
    /// pack `makeGadget()->field` types its receiver cross-file.
    pub fn sub_return_type_at_arity_ctx(
        &self,
        sub_name: &str,
        arity: ArgCount,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        let ctx = self.bag_context(module_index);
        crate::model::witnesses::query_sub_return_type(
            &self.witnesses,
            &self.symbols,
            sub_name,
            arity,
            None,
            Some(&ctx),
        )
    }

    /// List hash keys that have been written to on instances of `class`.
    /// Powers dynamic-key completion: `$self->{` completes
    /// with both `has`-declared keys and keys observed as write
    /// targets across the class's methods.
    #[cfg(test)]
    pub fn mutated_keys_on_class(&self, class: &str, module_index: Option<&dyn CrossFileLookup>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for r in self.refs.every().filter(|r| r.access.is_write() && matches!(r.kind, RefKind::HashKeyAccess { .. })) {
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
                    self.symbols.globals(&name, &package).find(|s| match s.detail {
                        SymbolDetail::Variable { decl_kind: DeclKind::Our | DeclKind::PackageWide, .. } => !minted,
                        SymbolDetail::Variable { decl_kind: DeclKind::Implicit | DeclKind::Mention, .. } => minted,
                        _ => false,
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
        match self.symbols.fact_of_declaration(name, scope, at) {
            ScopeHolds::Declared(id) => return (Binding::Lexical(self.binding_symbol(id)), scope),
            // A use inside a declaring statement reads what the declaration
            // shadows, so it binds further out.
            ScopeHolds::Gated | ScopeHolds::Nothing => {}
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
            .filter(|s| s.kind == SymKind::Variable)
            .map(|s| s.id)
    }

    /// What the declaration `sym` holds at `point`: its own binding's
    /// value, never that of another declaration spelled like it.
    pub fn declared_value_type(
        &self,
        sym: SymbolId,
        point: Point,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        self.place_type_whole(&self.declared_place(sym), ReadPoint::position(point), module_index)
    }

    /// The variable `param` binds, found where it is bound: its name is how
    /// the signature writes it (`&$x`, `*args`), which may be more than the
    /// variable's.
    pub fn param_symbol(&self, param: &ParamInfo) -> Option<SymbolId> {
        Some(self.symbols.declared_at(param.binding_site?).find(|s| s.kind == SymKind::Variable)?.id)
    }

    /// The type parameter `param` is DECLARED to take: its declaration's
    /// bound, read where the call binds it (`ParamInfo::binding_site`), so
    /// no write in the body moves it. `None` when no declaration bounds it.
    pub fn param_declared_type(
        &self,
        param: &ParamInfo,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        let sym = self.param_symbol(param)?;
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
    /// first rebind of its binding inside the region; one rebound between
    /// its test and the region holds nowhere.
    pub(crate) fn bind_variable_regions(&mut self, facts: Vec<super::VariableRegion>, control: &super::ControlView, untraced: &[super::UntracedWrite]) {
        use crate::model::witnesses::WitnessAttachment;
        if facts.is_empty() {
            return;
        }
        let rebinds = self.rebind_index_with(untraced);
        let paths = super::Paths::of(control);
        let mut held = Vec::with_capacity(facts.len());
        for super::VariableRegion { fact: mut w, since } in facts {
            bind_variable_witness(&mut w, &self.scopes, |n, at, sc| self.variable_binding_of(n, at, sc));
            let place = match &w.attachment {
                WitnessAttachment::Uses(of) => &**of,
                a => a,
            };
            let written = |over| match place {
                WitnessAttachment::Place(p) => rebinds.earliest_in(p, over),
                _ => None,
            };
            for span in super::proved_region(true, w.span, since.as_slice(), &paths, written) {
                held.push(crate::model::witnesses::Witness { span, ..w.clone() });
            }
        }
        for w in held {
            self.witnesses.push(w);
        }
    }

    fn variable_use_in(&self, name: &str, at: Point, scope: ScopeId) -> VariableUse {
        let chain = variable_lookup_chain(&self.scopes, scope, name);
        // A member is in force throughout its class, wherever it is declared
        // — a pack's too, which the ref binders reach through its receiver.
        variable_use(name, at, chain, self.package_at(at), self.names(), &self.symbols, FieldsSeen::Throughout)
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
        for r in self.refs().every() {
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
            if !self.closed_shape_is_whole_story(var_text, r.span.start) {
                continue;
            }
            let read = |reads: Reads| self.variable_type_reading(var_text, r.read_point(), module_index, reads);
            let Some(known_keys) = keys_lacking(&r.target_name, read) else { continue };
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
            let Some(known_keys) = keys_lacking(key, |reads| self.expr_type_reading(base_span, module_index, reads)) else { continue };
            out.push(KeyTypoSite {
                span: w.span,
                key: key.clone(),
                known_keys,
                spelling: None,
            });
        }
        out
    }

    /// The return type this file states for a named sub/method.
    #[cfg(test)]
    pub fn sub_return_type_local(&self, name: &str) -> Option<InferredType> {
        self.symbols.callables_named(name).find_map(|s| self.symbol_return_type_stated(s.id, None))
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
        debug_assert!(!self.bag_is_evicted(), "how a callable ends is read off a bag-evicted analysis: read the file's surface (`Surface::callable_ends`)");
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
        // about how it ends reads as does not. Read off the symbol.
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
                if t.optional_inner().is_some() {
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
