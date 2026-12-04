//! Cursor-anchored queries: definition/references/highlights,
//! rename and field-group projection machinery.

use super::*;

/// The `(owner, key)` pairs a held-value question is being answered under:
/// a value that leads back to one of them names no owner.
type HeldAsked = Vec<(HashKeyOwner, String)>;

impl FileAnalysis {
    // ---- Cursor lookup methods ----

    /// Find the ref at a given point (cursor position).
    pub fn ref_at(&self, point: Point) -> Option<&Ref> {
        // Narrowest span wins; among equal spans a companion (see
        // `Ref::is_cursor_companion`) yields to the token's own ref.
        self.refs.iter()
            .filter(|r| contains_point(&r.span, point))
            .min_by_key(|r| (span_size(&r.span), r.is_cursor_companion(&self.pack) as u8))
    }

    /// Where the write whose target token holds `point` lands — the point
    /// from which the token's variable holds the value that write gives.
    /// `None` off a written token.
    pub fn write_lands_at(&self, point: Point) -> Option<Point> {
        self.flow_edges
            .iter()
            .find(|fe| fe.target_token.is_some_and(|t| contains_point(&t, point)))
            .map(|fe| fe.target_at)
    }

    /// The construction a class token at `point` makes (`new Foo(…)`): the
    /// cursor companion `ref_at` passes over for the token's own reference.
    pub fn construction_at(&self, point: Point) -> Option<&Ref> {
        self.refs.iter().find(|r| r.constructs() && contains_point(&r.span, point))
    }

    /// Find the symbol whose selection_span contains the point.
    pub fn symbol_at(&self, point: Point) -> Option<&Symbol> {
        // A mention is anchored on a use, which declares nothing.
        self.symbols.iter().find(|s| contains_point(&s.selection_span, point) && !s.is_mention())
    }

    /// The innermost callable (Sub/Method) whose body span contains the
    /// point — the "who is calling from here" question the call-hierarchy
    /// incoming projection groups reference sites by. `None` for top-level
    /// code (import-time calls, scripts): there is no callable to report.
    pub fn enclosing_callable_at(&self, point: Point) -> Option<&Symbol> {
        if let Some(owner) = owning_callable(&self.scopes, self.scope_at(point)) {
            return Some(self.symbol(owner));
        }
        // A body the document mints as a plain block (R) or on another node
        // than its callable carries no owner: the span walk answers there.
        self.symbols
            .iter()
            .filter(|s| {
                matches!(s.kind, SymKind::Sub | SymKind::Method) && contains_point(&s.span, point)
            })
            .min_by_key(|s| span_size(&s.span))
    }

    /// The method whose object the code at `point` runs on: the innermost
    /// scope's `Scope::runs_on`, as the extractor minted it.
    pub fn runs_on_at(&self, point: Point) -> Option<SymbolId> {
        self.scope_at(point).and_then(|sc| self.scope(sc).runs_on)
    }

    /// The owner of the hash key under the cursor — from the access ref
    /// (`$cfg->{key}`, `key_owner`) or the key's def symbol (Moo `has`,
    /// return-shape keys). `None` = the key is unowned and cross-file
    /// queries have nothing to pin on.
    pub fn hash_key_owner_at(&self, point: Point, module_index: Option<&dyn CrossFileLookup>) -> Option<HashKeyOwner> {
        if let Some(o) = self
            .ref_at(point)
            .filter(|r| matches!(r.kind, RefKind::HashKeyAccess { .. }))
            .and_then(|r| self.key_owner(r, module_index))
        {
            return Some(o);
        }
        match self.symbol_at(point).map(|s| &s.detail) {
            Some(SymbolDetail::HashKeyDef { owner, .. }) => Some(owner.clone()),
            _ => None,
        }
    }

    // ---- High-level queries ----

    /// Go-to-definition: resolve the symbol at cursor to its definition span.
    pub fn find_definition(&self, point: Point, module_index: Option<&dyn CrossFileLookup>) -> Option<Span> {
        // 1. Check if cursor is on a ref
        if let Some(r) = self.ref_at(point) {
            match &r.kind {
                RefKind::Variable => {
                    // A `Mention` is no definition: the global is declared
                    // elsewhere, if anywhere (the adapter's cross-file arm).
                    if let Some(sym) = r.resolved_symbol().map(|id| self.symbol(id)).filter(|s| !s.is_mention()) {
                        return Some(sym.selection_span);
                    }
                    // A spelled receiver is an instance of its method's
                    // class: that class's declaration is what it names.
                    if let Some(method) = r.receiver_method() {
                        return self.symbol(method).package.as_deref().and_then(|class| self.find_type_decl(class));
                    }
                }
                RefKind::FunctionCall | RefKind::ImportedName => {
                    // Package-scoped: pick the sub whose package
                    // matches the ref's resolved_package. When the
                    // call pinned a specific package (import or
                    // local-package match), we MUST NOT jump to a
                    // same-named sub in a different package — that's
                    // the cross-class collision we're specifically
                    // guarding against. Qualified calls (`Foo::baz()`)
                    // carry the full path in `target_name` but symbols are
                    // keyed by bare name — match on the unqualified tail and
                    // pin via `resolved_package` (the qualifier).
                    if let Some(sid) = self
                        .package_scoped_callable(r.unqualified_target_name(self.names()), r.resolved_package())
                    {
                        return Some(self.symbol(sid).selection_span);
                    }
                    // Nothing local; leave cross-file resolution to
                    // the LSP adapter (symbols::find_definition).
                }
                // The first name of its table it may denote that this file
                // declares: the one its extraction pinned.
                RefKind::Constant => {
                    if let Some(sym) = self.free_name_symbol(r) {
                        return Some(sym.selection_span);
                    }
                }
                RefKind::MethodCall { .. } | RefKind::FieldAccess { .. } => {
                    // Member dispatch is the frozen edge, full stop.
                    // `Local` lands on the local symbol; `CrossFile`
                    // returns None so the LSP adapter resolves via the
                    // ModuleIndex; a `None` edge (invocant didn't infer —
                    // genuinely untyped receiver, e.g. `my $x = external();
                    // $x->m`) returns None: honest miss. There is NO
                    // same-name fallback — a typed OR chained-method-return
                    // receiver now carries a real edge
                    // (`resolve_receiver` resolves chain
                    // receivers via `expr_type_at_span`), so jumping to an
                    // arbitrary same-named sub when the class can't infer is
                    // never right (the `->new` / `'Users#create'` flood, the
                    // libwww untyped-receiver case).
                    match r.method_target() {
                        Some(MethodTarget::Local { sym_id, .. }) => {
                            return Some(self.symbol(*sym_id).selection_span);
                        }
                        Some(MethodTarget::CrossFile { .. }) | None => {
                            return None;
                        }
                    }
                }
                RefKind::PackageRef => {
                    // Type space first; on a miss, value space. A pack
                    // grammar's TYPE guess in a type/value-ambiguous slot
                    // (a template argument `MakeError<StatusCode::kNotFound>`,
                    // `Buffer<MAX>`) mints a PackageRef for a VALUE token —
                    // the structural gates are pack-only shapes, so Perl
                    // package refs never take the fallback.
                    return self.find_type_decl(&self.spelled_identity(r)).or_else(|| {
                        self.symbols_named(&r.target_name)
                            .iter()
                            .map(|&sid| self.symbol(sid))
                            .find(|s| {
                                self.symbol_is_class_content(s)
                                    || self.symbol_is_file_scope_value(s)
                            })
                            .map(|s| s.selection_span)
                    });
                }
                RefKind::HashKeyAccess { .. } => {
                    // The pre-resolved owner, else the one read off the
                    // key's call; a call's key belongs to the callable the
                    // call dispatches to.
                    if let Some(def) = self.arg_key_callee(r, module_index).and_then(|callee| {
                        callee.key_defs(self, module_index, r.arg_key_place()).into_iter().find(|(home, d)| home.is_none() && d.name == r.target_name)
                    }) {
                        return Some(def.1.selection_span);
                    }
                    let owner = self.key_owner(r, module_index);
                    if let Some(owner) = owner {
                        let declared = self.declaring_input(&owner, module_index);
                        for owner in std::iter::once(&owner).chain(declared.as_ref()) {
                            for def in self.hash_key_defs_for_owner(owner) {
                                if def.name == r.target_name {
                                    return Some(def.selection_span);
                                }
                            }
                        }
                    }
                }
                RefKind::ContainerAccess => {
                    return self.resolve_variable(&r.target_name, point)
                        .map(|sym| sym.selection_span);
                }
                RefKind::DispatchCall { .. } if r.handler_owner().is_some() => {
                    let key = r.handler_key().unwrap();
                    // Go-to-def on a dispatch call site lands at the
                    // first stacked Handler for this key. Features that
                    // want all registrations walk `refs_to_symbol` or use
                    // `refs_to` with `TargetKind::Handler`.
                    if let Some(sym) = self.symbols.iter().find(|s| self.handler_answers(s, key, module_index)) {
                        return Some(sym.selection_span);
                    }
                    // No LOCAL Handler — the registration is cross-file.
                    // Return None (terminal) so the LSP adapter's cross-file
                    // DispatchCall resolver runs. Falling through to the
                    // `symbol_at` fallback below would wrongly grab whatever
                    // symbol overlaps the call-arg string (e.g. a synthesized
                    // hash-key def at the same span).
                    return None;
                }
                RefKind::DispatchCall { .. } => {}
            }
        }

        // 2. Check if cursor is on a symbol declaration
        if let Some(sym) = self.symbol_at(point) {
            return Some(sym.selection_span);
        }

        None
    }

    /// Find all references to the symbol at cursor (span projection of
    /// `find_occurrences`).
    pub fn find_references(
        &self,
        point: Point,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<Span> {
        self.find_occurrences(point, module_index)
            .into_iter()
            .map(|(span, _)| span)
            .collect()
    }

    /// THE in-file occurrence union: every same-identity site in this file,
    /// with its access classification. The single spelling behind the whole
    /// in-file family — `find_references` projects the spans, `rename_at`
    /// turns them into edits, and the CandidateSet's `references()`/
    /// `highlights()` Local arm reads it directly, so the verbs cannot
    /// drift on what "the occurrences of this cursor" means.
    pub fn find_occurrences(
        &self,
        point: Point,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<(Span, AccessKind)> {
        // A field group's spellings reference each other — from any of
        // them, surface all of them (the same union rename rewrites).
        // Group spans are bare-name tokens with no recorded access shape.
        if let Some(g) = self.field_group_at(point) {
            return self
                .field_group_spans(&g, module_index)
                .into_iter()
                .map(|s| (s, AccessKind::Read))
                .collect();
        }
        // A lexical hash key (`my %opts = (k => …); $opts{k}`): every same-key
        // access on the same `my %h` — keyed by the variable's `def_scope`, so a
        // shadowing `%h` in an inner block stays its own set — is one renameable
        // unit, single-file (no owner reaches another file).
        if let Some(pairs) = self.lexical_hash_key_refs(point, module_index) {
            return pairs;
        }
        if let Some((target_id, include_decl)) = self.resolve_target_at(point, module_index) {
            let mut results = self.collect_refs_for_target(target_id, include_decl, module_index);
            results.sort_by_key(|(s, _)| (s.start.row, s.start.column));
            results.dedup_by(|a, b| a.0.start == b.0.start && a.0.end == b.0.end);
            results
        } else {
            Vec::new()
        }
    }

    /// Occurrences of a lexical hash key under the cursor — every `$h{key}`
    /// access (with its read/write access) on the same `my %h`, plus the
    /// literal key in the declaration.
    /// `None` when the cursor isn't on a `Variable`-owned hash key.
    /// Matched on the owner's `def_scope` (the `%h` declaration) so an unrelated
    /// or shadowing same-named hash never bleeds in. Single-file by nature — a
    /// `my` lexical is unreachable from another file.
    fn lexical_hash_key_refs(&self, point: Point, module_index: Option<&dyn CrossFileLookup>) -> Option<Vec<(Span, AccessKind)>> {
        let r = self.ref_at(point)?;
        if !matches!(r.kind, RefKind::HashKeyAccess { .. }) {
            return None;
        }
        let HashKeyOwner::Variable { name: var, def_scope } = self.hash_key_owner_at(point, module_index)? else {
            return None;
        };
        // The owner identifies the variable by (bare name, def_scope): the
        // sigil-stripped name distinguishes two hashes declared in the SAME
        // scope (`my %a` vs `my %b`), and `def_scope` distinguishes a shadowing
        // `%h` in an inner block. Key + that pair pins exactly this hash's key.
        let bare = |n: &str| n.trim_start_matches(['$', '@', '%']).to_string();
        let want = bare(&var);
        let key = r.target_name.as_str();
        let mut pairs: Vec<(Span, AccessKind)> = self
            .refs
            .iter()
            .filter(|o| {
                o.target_name == key
                    && matches!(o.kind, RefKind::HashKeyAccess { .. })
                    && matches!(
                        self.key_owner(o, module_index),
                        Some(HashKeyOwner::Variable { name: on, def_scope: ds })
                            if ds == def_scope && bare(&on) == want
                    )
            })
            .map(|o| (o.span, o.access))
            .collect();
        pairs.sort_by_key(|(s, _)| (s.start.row, s.start.column));
        pairs.dedup_by(|a, b| a.0 == b.0);
        Some(pairs)
    }

    /// Shared implementation behind `find_occurrences`.
    fn collect_refs_for_target(
        &self,
        target_id: SymbolId,
        include_decl: bool,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<(Span, AccessKind)> {
        let sym = self.symbol(target_id);
        let mut results: Vec<(Span, AccessKind)> = Vec::new();

        // Include the declaration itself
        if include_decl {
            results.push((sym.selection_span, AccessKind::Declaration));
        }

        // O(1) lookup for every ref resolved to this symbol.
        // This covers variables, HashKeyAccess refs whose owner was resolved at
        // build time, and any future kinds that bind a resolved symbol.
        for &idx in self.refs_to_symbol(target_id) {
            let r = &self.refs[idx];
            results.push((r.span, r.access));
        }

        // For subs/methods/packages/classes, also find refs by name.
        // Scope-filter callable refs (Sub / Method) by the target
        // symbol's package — matches `resolve::refs_to` so
        // documentHighlight and references agree on "same callable".
        // Without this, cursor on one `create` highlights every other
        // same-named method/sub in the file regardless of class
        // (mojo-helper leaf on `_Helper::users` cross-highlighting
        // the route's `Users::create` ref, etc.).
        if matches!(sym.kind, SymKind::Sub | SymKind::Method | SymKind::Package | SymKind::Class | SymKind::Module) {
            let sym_package = sym.package.clone();
            for r in self.refs() {
                if r.resolved_symbol().is_some() { continue; }
                match (&r.kind, &sym.kind) {
                        (RefKind::FunctionCall | RefKind::ImportedName, SymKind::Sub) => {
                            // Match the bare callable name so qualified call
                            // sites (`Foo::baz()`, target_name "Foo::baz")
                            // pair with `sub baz`; `resolved_package` (the
                            // qualifier) still isolates same-named subs
                            // across packages.
                            if r.unqualified_target_name(self.names()) == sym.name
                                && r.resolved_package() == sym_package.as_deref() {
                                results.push((r.span, r.access));
                            }
                        }
                        (RefKind::MethodCall { method_name_span, .. },
                         SymKind::Sub | SymKind::Method) if r.unqualified_target_name(self.names()) == sym.name => {
                            // Same-class match only; unresolved or
                            // different-class invocants are excluded.
                            // Method-call ref.span covers the whole
                            // `$obj->foo(...)` expression so we use
                            // `method_name_span` to highlight just
                            // the identifier.
                            if sym_package.as_deref().is_some_and(|pkg| {
                                self.receiver_classes(r, module_index, ReceiverPolicy::Navigate).contains(pkg)
                            }) {
                                results.push((*method_name_span, r.access));
                            }
                        }
                        (RefKind::FieldAccess { member_name_span, .. },
                         SymKind::Field | SymKind::Variable) if r.unqualified_target_name(self.names()) == sym.name => {
                            if sym_package.as_deref().is_some_and(|pkg| {
                                self.receiver_classes(r, module_index, ReceiverPolicy::Navigate).contains(pkg)
                            }) {
                                results.push((*member_name_span, r.access));
                            }
                        }
                        (RefKind::PackageRef, SymKind::Package | SymKind::Class | SymKind::Module)
                            if r.target_name == sym.name =>
                            results.push((r.span, r.access)),
                        _ => {}
                }
            }
        }

        // Member-access refs (cpp `o->field` / `o->method()`) dispatch through
        // the frozen `Method` binding, not a resolved-symbol binding. Any
        // MethodCall whose edge landed on this symbol — via the SAME
        // ancestor walk goto-def uses — references it, whether the member is a
        // method or a data field (`Variable`/`Field`). Inheritance-aware for
        // free: every `->op_type` across every struct pasting a role macro
        // froze onto the one `BASEOP::op_type` member, so they splat together.
        for r in self.refs() {
            let Some(site) = r.member_site() else { continue };
            if let Some(MethodTarget::Local { sym_id, .. }) = r.method_target() {
                if *sym_id == target_id {
                    results.push((site.name_span, r.access));
                }
            }
        }

        // For hash key definitions, find all accesses with same owner + key name
        if let SymbolDetail::HashKeyDef { ref owner, .. } = sym.detail {
            for r in self.refs() {
                if matches!(r.kind, RefKind::HashKeyAccess { .. }) {
                    if r.target_name != sym.name {
                        continue;
                    }
                    // A call's key is its callee's, whichever callable
                    // the call reaches.
                    let matches = self.key_owner(r, module_index).is_some_and(|ro| owner.found_by(&ro));
                    if matches {
                        results.push((r.span, r.access));
                    }
                }
            }
        }

        results
    }

    /// Rename: return all spans + new text for renaming the symbol at cursor.
    pub fn rename_at(&self, point: Point, new_name: &str) -> Option<Vec<(Span, String)>> {
        // A Corinna field and its projections (`:param` constructor key,
        // `:reader` calls) are ONE renameable entity — rename from any
        // spelling rewrites all of them.
        if let Some(group) = self.field_group_at(point) {
            return Some(self.rename_field_group(&group, new_name));
        }
        if self.ref_at(point).is_some_and(|r| {
            matches!(r.kind, RefKind::Variable | RefKind::ContainerAccess)
                && crate::model::conventions::conventions_of(&self.language).is_special_variable(&r.target_name)
        }) {
            return None;
        }
        let refs = self.find_references(point, None);
        if refs.is_empty() {
            return None;
        }

        // A variable's name: rename rewrites only its trailing name token,
        // anchored at the span end, since a ref span may carry the sigil
        // (`$x`) or already be the bare token (`${x}`).
        let variable_name = self
            .ref_at(point)
            .filter(|r| matches!(r.kind, RefKind::Variable | RefKind::ContainerAccess))
            .map(|r| r.target_name.as_str())
            .or_else(|| {
                self.symbol_at(point)
                    .filter(|s| matches!(s.kind, SymKind::Variable | SymKind::Field))
                    .map(|s| s.name.as_str())
            });

        let edits: Vec<(Span, String)> = if let Some(old) = variable_name {
            let bare_name = self.names().strip_sigils(new_name);
            let base_len = self.names().strip_sigils(old).len();
            refs.into_iter().map(|span| {
                let name_span = Span {
                    start: Point::new(span.end.row, span.end.column.saturating_sub(base_len)),
                    end: span.end,
                };
                (name_span, bare_name.to_string())
            }).collect()
        } else {
            refs.into_iter().map(|span| (span, new_name.to_string())).collect()
        };

        Some(edits)
    }

    /// The renameable entity behind a Corinna field: `field $x :param
    /// :reader` is ONE name spelled three ways — the field variable, the
    /// constructor key (`Point->new(x => …)`), and the reader method
    /// (`$p->x`). The field is the source; the rest are projections
    /// (rule #9), so rename rewrites them together.
    fn field_group_at(&self, point: Point) -> Option<FieldGroup> {
        // Cursor on a `:$name` parameter, its key, or a use of its variable.
        if let Some(g) = self
            .symbol_at(point)
            .or_else(|| {
                self.ref_at(point)
                    .filter(|r| matches!(r.kind, RefKind::Variable))
                    .and_then(|r| r.resolved_symbol())
                    .map(|id| self.symbol(id))
            })
            .and_then(|s| self.param_group_of(s))
        {
            return Some(g);
        }
        // Cursor on a call's key whose callee is a parameter group here.
        if let Some(r) = self.ref_at(point).filter(|r| r.hash_key_owner().is_none() && r.arg_key_call().is_some()) {
            if let Some(g) = self.deferred_hash_key_owner(r, None).and_then(|o| self.input_group_named(&r.target_name, &o)) {
                return Some(g);
            }
        }
        // Cursor on a `has`-decl token: any of the stacked synthesized
        // symbols (accessor Method / ctor HashKeyDef) selects the pair.
        if let Some(s) = self.symbol_at(point) {
            if matches!(s.kind, SymKind::Method | SymKind::HashKeyDef) {
                if let Some(pkg) = s.package.as_deref() {
                    if let Some(g) = self.attr_pair_group(&s.name, pkg) {
                        // Only when the cursor is ON the decl token itself.
                        if contains_point(&g.decl_span.unwrap(), point) {
                            return Some(g);
                        }
                    }
                }
            }
        }
        // Cursor on the field decl, or on a use of its variable spelling.
        let field_sym = self
            .symbol_at(point)
            .and_then(|s| self.field_spelled_by(s))
            .or_else(|| {
                self.ref_at(point).and_then(|r| {
                    if !matches!(r.kind, RefKind::Variable) {
                        return None;
                    }
                    self.field_spelled_by(self.symbol(r.resolved_symbol()?))
                })
            });
        if let Some(sym) = field_sym {
            return self.field_group_of(sym);
        }
        // Cursor on a reader: `$p->x` where the dispatch class has
        // `field $x :reader` in THIS file, or `obj.count` on a member that is
        // itself the field.
        if let Some(r) = self.ref_at(point) {
            if r.member_site().is_some() {
                let bare = r.unqualified_target_name(self.names());
                for class in self.receiver_classes(r, None, ReceiverPolicy::Edge) {
                    if let Some(g) = self.field_group_named(bare, &class) {
                        if g.has_reader {
                            return Some(g);
                        }
                    }
                    // Moo accessor call → its attr pair (only when the
                    // pair really has an accessor — a key-only pair must
                    // not claim a method-call cursor).
                    if let Some(g) = self.attr_pair_group(bare, &class) {
                        if g.has_reader {
                            return Some(g);
                        }
                    }
                    // Name-mapped accessor call (`$w->has_size`, `clear_size`)
                    // → the attr it projects from. Symmetric with renaming the
                    // attr, which re-derives these names.
                    if let Some(attr) = self.attr_for_mapped_accessor(bare, &class) {
                        if let Some(g) = self.attr_group_for(&attr, &class) {
                            return Some(g);
                        }
                    }
                }
                return None;
            }
        }
        // Cursor on a constructor key (access at a call site, or the
        // synthesized def) owned by `Sub { class, new }`.
        let (key, owner) = match self
            .ref_at(point)
            .map(|r| (r, self.key_owner(r, None)))
        {
            // A call's key binds to its call; its owner is the callee's.
            Some((r, Some(o))) if matches!(r.kind, RefKind::HashKeyAccess { .. }) => {
                (r.target_name.clone(), o)
            }
            _ => match self.symbol_at(point) {
                Some(s) if matches!(s.kind, SymKind::HashKeyDef) => match &s.detail {
                    SymbolDetail::HashKeyDef { owner, .. } => (s.name.clone(), owner.clone()),
                    _ => return None,
                },
                _ => return None,
            },
        };
        // The owner names the class: a constructor key (`Input{class,new}` —
        // `Foo->new(size => …)`), a bridged condition-arg (`Bridged` — DBIC
        // `search({col})`), or an internal slot (`Class` — `$self->{size}`).
        // A `Class`-owner deref reaches the attr ONLY if it's a real internal
        // slot (Moo/bless `InternalKey`); a bridged column isn't a hash slot, so
        // `$row->{col}` (a `Class` lookup) resolves to nothing here.
        let class = match &owner {
            HashKeyOwner::Input { .. } => match self.input_group_named(&key, &owner) {
                Some(g) => return Some(g),
                None => owner.constructor_class()?.to_string(),
            },
            HashKeyOwner::Bridged { class: c } => c.clone(),
            HashKeyOwner::Class(c) => {
                let has_internal = self.attr_projections.iter().any(|a| {
                    a.class == *c
                        && a.attr == key
                        && matches!(a.kind, AttrProjectionKind::InternalKey)
                });
                if !has_internal {
                    return None;
                }
                c.clone()
            }
            _ => return None,
        };
        self.attr_group_for(&key, &class)
    }

    /// The attr a name-mapped accessor projects from: `has_size` /
    /// `clear_size` → `size`. Moo's `predicate`/`clearer`/`writer`/… mint an
    /// `Accessor` projection whose `method` is the derived name; the reverse
    /// lookup lets a cursor on that method reach the one attr group (rule #9:
    /// every projection traces back to its source). The bare reader
    /// (`method == attr`) is the identity case the caller already handles.
    fn attr_for_mapped_accessor(&self, method: &str, class: &str) -> Option<String> {
        self.attr_projections.iter().find_map(|a| match &a.kind {
            // Only a name that EMBEDS the attr (`has_size` for `size`, affix
            // `Some`) reverse-maps to the attr group — renaming the attr
            // re-derives it. A custom name that does NOT embed the attr
            // (`predicate => 'is_ready'` for `size`, affix `None`) is an
            // independent method: a cursor on it must rename IT, not the attr
            // (else the click renames a different token), so it doesn't map back.
            AttrProjectionKind::Accessor { method: m, affix: Some(_) }
                if a.class == class && m == method && a.attr != method =>
            {
                Some(a.attr.clone())
            }
            _ => None,
        })
    }

    /// The attr group for `attr` on `class`, whether it's a Corinna field
    /// (variable-backed) or a Moo/`has`-style pair. One entry point so every
    /// spelling (decl, ctor key, internal slot, reader, mapped accessor)
    /// resolves to the same group.
    fn attr_group_for(&self, attr: &str, class: &str) -> Option<FieldGroup> {
        self.field_group_named(attr, class).or_else(|| self.attr_pair_group(attr, class))
    }

    /// The group of the field `class` declares for `attr`, however the
    /// field's own name spells it.
    fn field_group_named(&self, attr: &str, class: &str) -> Option<FieldGroup> {
        self.symbols
            .iter()
            .filter(|s| s.kind == SymKind::Field && s.package.as_deref() == Some(class))
            .find_map(|s| self.field_group_of(s).filter(|g| g.bare == attr))
    }

    /// The field `sym` spells: itself, or the member a bare name was
    /// declared with from one token (python's class-body binding).
    fn field_spelled_by<'s>(&'s self, sym: &'s Symbol) -> Option<&'s Symbol> {
        match sym.kind {
            SymKind::Field => Some(sym),
            SymKind::Variable | SymKind::HashKeyDef => self.declared_together(sym).find(|f| f.kind == SymKind::Field),
            _ => None,
        }
    }

    /// A synthesized attr pair: accessor Method + HashKeyDef minted from
    /// the one `has 'name'` / `add_columns` token, linked at synthesis
    /// through `Symbol::declared_with` — the relation is a fact the
    /// minting site recorded, never a span coincidence a real `sub name`
    /// could share.
    fn attr_pair_group(&self, bare: &str, class: &str) -> Option<FieldGroup> {
        // (1) Constructor-key pairing (Moo/Mojo `has`): the ctor-key HashKeyDef
        // is the anchor; the accessor (if any) is its declared twin.
        if let Some(key_def) = self.symbols.iter().find(|s| {
            matches!(s.kind, SymKind::HashKeyDef)
                && s.name == bare
                && matches!(
                    &s.detail,
                    SymbolDetail::HashKeyDef { owner, .. } if owner.constructor_class() == Some(class)
                )
                // A `sub new(:$name)` parameter's key is its parameter's group.
                && self.param_group_of(s).is_none()
        }) {
            let accessor = self.declared_together(key_def).find(|s| matches!(s.kind, SymKind::Method));
            return Some(FieldGroup {
                spelling_sym: None,
                private: false,
                decl_span: Some(key_def.selection_span),
                class: class.to_string(),
                bare: bare.to_string(),
                input: Some(HashKeyOwner::named_input(Some(class.to_string()), "new")),
                attr: true,
                has_reader: accessor.is_some(),
                reader_kind: MemberKind::CALLABLE,
            });
        }
        // (1b) A blessed slot (`bless { name => … }, $class`): the key the
        // constructor returns is an instance slot of the class, so it anchors
        // the slot's group — its `$self->{name}` reads — though no caller
        // passes it by that name.
        if let Some(key_def) = self.symbols.iter().find(|s| {
            matches!(s.kind, SymKind::HashKeyDef)
                && s.name == bare
                && matches!(
                    &s.detail,
                    SymbolDetail::HashKeyDef { owner: HashKeyOwner::Sub { package: Some(p), .. }, .. } if p == class
                )
                && self.attr_projections.iter().any(|a| {
                    a.class == class && a.attr == bare && matches!(a.kind, AttrProjectionKind::InternalKey)
                })
        }) {
            return Some(FieldGroup {
                spelling_sym: None,
                private: false,
                decl_span: Some(key_def.selection_span),
                class: class.to_string(),
                bare: bare.to_string(),
                input: None,
                attr: true,
                has_reader: false,
                reader_kind: MemberKind::CALLABLE,
            });
        }
        // (2) Class-key pairing (DBIC `add_columns`, Class::Accessor): an
        // accessor Method whose declared twin is a `Bridged`-owned
        // HashKeyDef. The key side is reached via the `has_class_key`
        // member; here we just confirm the pair exists and pin the decl span.
        let accessor = self.symbols.iter().find(|s| {
            matches!(s.kind, SymKind::Method)
                && s.name == bare
                && s.package.as_deref() == Some(class)
        })?;
        let paired = self.declared_together(accessor).any(|s| {
            matches!(s.kind, SymKind::HashKeyDef)
                && matches!(
                    &s.detail,
                    SymbolDetail::HashKeyDef { owner: HashKeyOwner::Bridged { class: c }, .. } if c == class
                )
        });
        if !paired {
            return None;
        }
        Some(FieldGroup {
            spelling_sym: None,
            private: false,
            decl_span: Some(accessor.selection_span),
            class: class.to_string(),
            bare: bare.to_string(),
            input: None,
                attr: true,
            has_reader: true,
            reader_kind: MemberKind::CALLABLE,
        })
    }

    fn field_group_of(&self, sym: &Symbol) -> Option<FieldGroup> {
        // A member declared with a bare name from one token is the field
        // itself: read through the class, shared down the hierarchy like
        // any member, its bare name's uses the variable spellings.
        if let Some(twin) = self.declared_together(sym).find(|t| t.kind == SymKind::Variable) {
            // A promoted constructor parameter is also the key a call
            // passes it by.
            let input = self.declared_together(sym).find_map(|t| match &t.detail {
                SymbolDetail::HashKeyDef { owner: o @ HashKeyOwner::Input { .. }, .. } => Some(o.clone()),
                _ => None,
            });
            return Some(FieldGroup {
                spelling_sym: Some(twin.id),
                private: false,
                decl_span: None,
                class: sym.package.clone()?,
                bare: sym.name.clone(),
                input,
                attr: true,
                has_reader: true,
                reader_kind: MemberKind::of_symbol(sym),
            });
        }
        let SymbolDetail::Field { .. } = sym.detail else {
            return None;
        };
        if !sym.name.starts_with('$') {
            return None;
        }
        Some(FieldGroup {
            spelling_sym: Some(sym.id),
            private: true,
            decl_span: None,
            class: sym.package.clone()?,
            bare: sym.name[1..].to_string(),
            input: sym.flags.contains(SymbolFlags::PARAM).then(|| HashKeyOwner::named_input(sym.package.clone(), "new")),
            attr: true,
            has_reader: sym.flags.contains(SymbolFlags::READER),
            reader_kind: MemberKind::CALLABLE,
        })
    }

    /// The group of a by-name parameter: the variable the body reads and
    /// the key a call passes, declared from one `:$name` token.
    fn param_group_of(&self, sym: &Symbol) -> Option<FieldGroup> {
        // A promoted parameter's field is the group (`field_group_of`).
        if self.declared_together(sym).any(|t| t.kind == SymKind::Field) {
            return None;
        }
        let twin_of = |kind| self.declared_together(sym).find(|t| t.kind == kind);
        let (var, key) = match sym.kind {
            SymKind::Variable => (sym, twin_of(SymKind::HashKeyDef)?),
            SymKind::HashKeyDef => (twin_of(SymKind::Variable)?, sym),
            _ => return None,
        };
        let SymbolDetail::HashKeyDef { owner, .. } = &key.detail else {
            return None;
        };
        let package = match owner {
            HashKeyOwner::Input { package, .. } => package.as_deref(),
            HashKeyOwner::AnonInput { callable, .. } => self.symbol(*callable).package.as_deref(),
            _ => return None,
        };
        Some(FieldGroup {
            spelling_sym: Some(var.id),
            private: true,
            decl_span: None,
            class: package.map(str::to_string).unwrap_or_default(),
            bare: key.name.clone(),
            input: Some(owner.clone()),
            attr: false,
            has_reader: false,
            reader_kind: MemberKind::CALLABLE,
        })
    }

    /// The parameter group `owner`'s callable declares for the key `bare`.
    fn input_group_named(&self, bare: &str, owner: &HashKeyOwner) -> Option<FieldGroup> {
        self.symbols
            .iter()
            .filter(|s| s.kind == SymKind::HashKeyDef && s.name == bare)
            .filter(|s| matches!(&s.detail, SymbolDetail::HashKeyDef { owner: o, .. } if o == owner))
            .find_map(|s| self.param_group_of(s).or_else(|| self.field_group_of(self.field_spelled_by(s)?)))
    }

    /// The parameter group by its callable's input owner — the
    /// consumer-side entry for a call key in another file.
    pub fn input_projections_named(&self, bare: &str, owner: &HashKeyOwner) -> Option<FieldProjections> {
        self.input_group_named(bare, owner).map(|g| self.projections_of(g))
    }

    /// A call key's input owner on the class that declares the callable
    /// the call dispatches to, where that is an ancestor of the class the
    /// call names; `None` when the call names the declaring class itself.
    pub fn declaring_input(&self, owner: &HashKeyOwner, module_index: Option<&dyn CrossFileLookup>) -> Option<HashKeyOwner> {
        let HashKeyOwner::Input { package: Some(class), name, slot } = owner else {
            return None;
        };
        let declaring = self.resolve_method_in_ancestors(class, name, module_index)?.class().to_string();
        (*declaring != **class).then(|| HashKeyOwner::Input { package: Some(declaring.into()), name: name.clone(), slot: *slot })
    }

    /// The class's projections of the group's name (accessors, slots) —
    /// none for a parameter's group, which a same-named attr of the
    /// callable's package must not join.
    fn class_projections<'s>(&'s self, g: &'s FieldGroup) -> impl Iterator<Item = &'s AttrProjection> + 's {
        self.attr_projections.iter().filter(move |a| g.attr && a.class == g.class && a.attr == g.bare)
    }

    /// The variable spelling's span narrowed to the bare name: a Corinna
    /// field's `$` survives a rename.
    fn bare_spelling(&self, g: &FieldGroup, sym: SymbolId, span: Span) -> Span {
        let sigil = self.symbol(sym).name.len().saturating_sub(g.bare.len());
        Span { start: Point::new(span.start.row, span.start.column + sigil), end: span.end }
    }

    /// Union of edits for every spelling in a field group, all written as
    /// the bare name: variable occurrences contribute sigil-skipped spans
    /// (the `$` survives), constructor keys and reader calls their own
    /// bare-token spans.
    fn rename_field_group(&self, g: &FieldGroup, new_name: &str) -> Vec<(Span, String)> {
        let bare_new = new_name.trim_start_matches(['$', '@', '%']);
        let bare: Vec<(Span, String)> = self
            .field_group_spans_bare(g, None)
            .into_iter()
            .map(|s| (s, bare_new.to_string()))
            .collect();
        let mut edits = bare.clone();
        for (method, affix) in self
            .class_projections(g)
            .filter_map(|a| match &a.kind {
                AttrProjectionKind::Accessor { method, affix } => {
                    Some((method.clone(), affix.clone()))
                }
                _ => None,
            })
        {
            // References-only when the name doesn't embed the attr — a
            // custom `writer => 'store_it'` can't be re-derived.
            let Some((pre, suf)) = affix else { continue };
            let new_method = format!("{}{}{}", pre, bare_new, suf);
            for span in self.mapped_member_spans(g, &method) {
                // A synthesized member's decl span IS the group decl token,
                // which the bare edit already covers — never double-edit.
                if bare.iter().any(|(b, _)| *b == span) {
                    continue;
                }
                edits.push((span, new_method.clone()));
            }
        }
        edits.sort_by_key(|(s, _)| (s.start.row, s.start.column));
        edits.dedup_by(|a, b| a.0 == b.0);
        edits
    }

    /// Every in-file spelling of a name-mapped member: its call sites
    /// (class-checked) and a user-written decl (`sub _build_size`), which
    /// unlike synthesized members does NOT sit on the group decl token.
    fn mapped_member_spans(&self, g: &FieldGroup, method: &str) -> Vec<Span> {
        let mut spans = Vec::new();
        for r in self.refs() {
            if let RefKind::MethodCall { method_name_span, .. } = &r.kind {
                if r.unqualified_target_name(self.names()) != method {
                    continue;
                }
                if self.receiver_classes(r, None, ReceiverPolicy::Edge).contains(&g.class) {
                    spans.push(*method_name_span);
                }
            }
        }
        for s in &self.symbols {
            if matches!(s.kind, SymKind::Sub | SymKind::Method)
                && s.name == method
                && s.package.as_deref() == Some(g.class.as_str())
            {
                spans.push(s.selection_span);
            }
        }
        spans
    }

    /// Every in-file spelling of a field group as bare-name spans: the
    /// field variable (decl + body uses, sigil skipped so the `$`
    /// survives a bare-text rewrite), constructor keys at call sites,
    /// reader calls. Sorted, deduped — the uniform currency for both
    /// rename (write the new bare name at each) and references.
    fn field_group_spans(&self, g: &FieldGroup, module_index: Option<&dyn CrossFileLookup>) -> Vec<Span> {
        let mut spans = self.field_group_spans_bare(g, module_index);
        for a in self
            .class_projections(g)
        {
            if let AttrProjectionKind::Accessor { method, .. } = &a.kind {
                spans.extend(self.mapped_member_spans(g, method));
            }
        }
        spans.sort_by_key(|s| (s.start.row, s.start.column));
        spans.dedup();
        spans
    }

    /// The bare-name spellings only (variable, decl token, ctor keys,
    /// reader calls) — the set a rename writes the plain new name at.
    /// Name-mapped members re-derive their own names instead.
    fn field_group_spans_bare(&self, g: &FieldGroup, module_index: Option<&dyn CrossFileLookup>) -> Vec<Span> {
        let mut spans: Vec<Span> = Vec::new();
        // The field variable: decl + every body use. Moo attrs have no
        // variable side; their decl token contributes directly.
        if let Some(sym) = g.spelling_sym {
            for (span, _access) in self.collect_refs_for_target(sym, true, None) {
                spans.push(self.bare_spelling(g, sym, span));
            }
        }
        if let Some(decl) = g.decl_span {
            spans.push(decl);
        }
        // Constructor keys at call sites.
        if let Some(owner) = &g.input {
            spans.extend(self.input_key_sites(owner, &g.bare, module_index));
        }
        // Reader calls (`$p->x`) and reads (`obj.count`) dispatching to
        // this class.
        if g.has_reader {
            for r in self.refs() {
                if let Some(site) = r.member_site() {
                    if r.unqualified_target_name(self.names()) != g.bare {
                        continue;
                    }
                    if self.receiver_classes(r, None, ReceiverPolicy::Edge).contains(&g.class) {
                        spans.push(site.name_span);
                    }
                }
            }
        }
        // Internal hash slots — present iff the synthesis minted the
        // InternalKey projection (hash-backed repr; Corinna never does).
        // STRICT Class-owner equality: `found_by` broadening would leak
        // other subs' same-named arg keys into the group.
        if self.class_projections(g).any(|a| matches!(a.kind, AttrProjectionKind::InternalKey)) {
            for r in self.refs().iter().filter(|r| r.target_name == g.bare && matches!(r.kind, RefKind::HashKeyAccess { .. })) {
                if matches!(self.key_owner(r, module_index), Some(HashKeyOwner::Class(c)) if c == g.class) {
                    spans.push(r.span);
                }
            }
        }
        spans.sort_by_key(|s| (s.start.row, s.start.column));
        spans.dedup();
        spans
    }

    /// The keys this file's calls pass `owner`'s callable by the name `bare`.
    fn input_key_sites(&self, owner: &HashKeyOwner, bare: &str, module_index: Option<&dyn CrossFileLookup>) -> Vec<Span> {
        let mut spans = Vec::new();
        for r in self.refs().iter().filter(|r| r.target_name == bare && matches!(r.kind, RefKind::HashKeyAccess { .. })) {
            let Some(o) = self.key_owner(r, module_index) else { continue };
            if o.found_by(owner) || self.declaring_input(&o, module_index).as_ref() == Some(owner) {
                spans.push(r.span);
            }
        }
        spans
    }

    /// A key ref's owner: the one the walk stamped (a plugin's, a pack's),
    /// else the one read with the index (a call's key, the class a
    /// variable's value is an instance of, the owner the syntax gives a
    /// lexical's group, the keys of the call a variable holds), else the
    /// variable's own grouping.
    pub fn key_owner(&self, r: &Ref, module_index: Option<&dyn CrossFileLookup>) -> Option<HashKeyOwner> {
        self.key_owner_past(r, module_index, &mut Vec::new())
    }

    /// `key_owner`, below the held values in `asked`.
    fn key_owner_past(&self, r: &Ref, module_index: Option<&dyn CrossFileLookup>, asked: &mut HeldAsked) -> Option<HashKeyOwner> {
        match r.hash_key_owner() {
            Some(o) if !matches!(o, HashKeyOwner::Variable { .. }) => Some(o.clone()),
            lexical => self.deferred_owner_past(r, module_index, asked).or_else(|| lexical.cloned()),
        }
    }

    /// The owner of the keys of the value `owner` holds under `key`
    /// (`$n->{next}` holds a node, so its keys are a node's): read off each
    /// value written there, the first that names an owner. A value written
    /// through the key being asked (`next => $n->{next}`) names none.
    pub fn held_keys_owner(
        &self,
        owner: &HashKeyOwner,
        key: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<HashKeyOwner> {
        self.held_keys_owner_past(owner, key, module_index, &mut Vec::new())
    }

    /// `held_keys_owner` of the key spelled at `point`: whose keys a
    /// subscript on that element reads.
    pub fn held_keys_owner_at(&self, point: Point, module_index: Option<&dyn CrossFileLookup>) -> Option<HashKeyOwner> {
        let r = self.ref_at(point).filter(|r| matches!(r.kind, RefKind::HashKeyAccess { .. }))?;
        let of = self.key_owner(r, module_index)?;
        self.held_keys_owner(&of, &r.target_name, module_index)
    }

    fn held_keys_owner_past(
        &self,
        owner: &HashKeyOwner,
        key: &str,
        module_index: Option<&dyn CrossFileLookup>,
        asked: &mut HeldAsked,
    ) -> Option<HashKeyOwner> {
        if asked.iter().any(|(o, k)| o == owner && k == key) {
            return None;
        }
        asked.push((owner.clone(), key.to_string()));
        let held = crate::model::stack::with_stack_headroom(|| {
            self.written_keys_owner(owner, key, module_index, asked).or_else(|| {
                // Written in the file that declares the owner.
                let idx = module_index?;
                let homes = match owner {
                    HashKeyOwner::Sub { package: Some(package), name } => idx
                        .defining_module_cached(package, name)
                        .or_else(|| idx.candidate_defining_sub(package, name))
                        .into_iter()
                        .collect(),
                    HashKeyOwner::Class(class) => idx.visible_def_candidates(class),
                    _ => Vec::new(),
                };
                homes.iter().map(|m| idx.whole_present(m)).filter(|fa| !std::ptr::eq(&**fa, self)).find_map(|fa| {
                    fa.written_keys_owner(owner, key, module_index, asked)
                })
            })
        });
        asked.pop();
        held
    }

    /// `held_keys_owner` over the writes this file makes.
    fn written_keys_owner(
        &self,
        owner: &HashKeyOwner,
        key: &str,
        module_index: Option<&dyn CrossFileLookup>,
        asked: &mut HeldAsked,
    ) -> Option<HashKeyOwner> {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let value_at = |site: Span| {
            self.witnesses.iter_attachment(&WitnessAttachment::KeyValue(site)).find_map(|w| match &w.payload {
                WitnessPayload::Edge(WitnessAttachment::Expr(value)) => Some(*value),
                _ => None,
            })
        };
        let declared = self.symbols.named(key).iter().map(|&id| self.symbol(id)).filter_map(|s| match &s.detail {
            SymbolDetail::HashKeyDef { owner: o, .. } if o.found_by(owner) => value_at(s.selection_span),
            _ => None,
        });
        for value in declared.collect::<Vec<_>>() {
            if let Some(held) = self.value_keys_owner(value, owner, module_index, asked) {
                return Some(held);
            }
        }
        for &i in self.refs.by_key(key) {
            let r = &self.refs[i];
            if !matches!(r.kind, RefKind::HashKeyAccess { .. }) || !r.access.is_write() {
                continue;
            }
            let Some(value) = value_at(r.span) else { continue };
            if !self.key_owner_past(r, module_index, asked).is_some_and(|o| o.found_by(owner)) {
                continue;
            }
            if let Some(held) = self.value_keys_owner(value, owner, module_index, asked) {
                return Some(held);
            }
        }
        None
    }

    /// The owner of the keys of the hash the expression at `value` yields,
    /// written under a key of `holder`: a literal's keys are the holder's
    /// own, an instance's its class's, a call's the callee's, a variable's
    /// that variable's, an element's the ones its key holds, a ternary's
    /// those of an arm.
    fn value_keys_owner(
        &self,
        value: Span,
        holder: &HashKeyOwner,
        module_index: Option<&dyn CrossFileLookup>,
        asked: &mut HeldAsked,
    ) -> Option<HashKeyOwner> {
        self.value_keys_owner_past(value, holder, module_index, asked, &mut Vec::new())
    }

    /// `value_keys_owner`, below the expressions in `through`: an
    /// expression whose value is its own names no owner.
    fn value_keys_owner_past(
        &self,
        value: Span,
        holder: &HashKeyOwner,
        module_index: Option<&dyn CrossFileLookup>,
        asked: &mut HeldAsked,
        through: &mut Vec<Span>,
    ) -> Option<HashKeyOwner> {
        use crate::model::witnesses::{Callee, Composite, ProjectionStep, WitnessAttachment, WitnessPayload};
        if through.contains(&value) {
            return None;
        }
        let stated: Vec<&WitnessPayload> =
            self.witnesses.iter_attachment(&WitnessAttachment::Expr(value)).map(|w| &w.payload).collect();
        if stated.iter().any(|p| matches!(p, WitnessPayload::Composite(c) if matches!(**c, Composite::Hash { .. }))) {
            return Some(holder.clone());
        }
        if let Some(class) = self.expr_type_at_span(value, module_index).and_then(|t| self.key_class_of(&t, module_index)) {
            return Some(HashKeyOwner::Class(class));
        }
        through.push(value);
        let owner = crate::model::stack::with_stack_headroom(|| {
            stated.into_iter().find_map(|payload| match payload {
                WitnessPayload::Edge(WitnessAttachment::Expr(inner)) => {
                    self.value_keys_owner_past(*inner, holder, module_index, asked, through)
                }
                // One of a ternary's arms: the first that names an owner.
                WitnessPayload::Edge(arms @ WitnessAttachment::BranchArm(_)) => {
                    let arms: Vec<Span> = self
                        .witnesses
                        .iter_attachment(arms)
                        .filter_map(|w| match &w.payload {
                            WitnessPayload::Edge(WitnessAttachment::Expr(arm)) => Some(*arm),
                            _ => None,
                        })
                        .collect();
                    arms.into_iter().find_map(|arm| self.value_keys_owner_past(arm, holder, module_index, asked, through))
                }
                WitnessPayload::Edge(WitnessAttachment::Expression(call)) => {
                    self.returned_keys_owner(self.refs.get(call.0 as usize)?, module_index)
                }
                WitnessPayload::Invoke { callee: Callee::Function { .. } | Callee::Package { .. }, .. } => {
                    let call = self.ref_at(value.start).filter(|r| matches!(r.kind, RefKind::FunctionCall))?;
                    self.returned_keys_owner(call, module_index)
                }
                WitnessPayload::Edge(WitnessAttachment::Place(place)) if place.is_variable() => {
                    let Binding::Lexical(sid) = place.root else { return None };
                    let var = self.symbol(sid);
                    let group = HashKeyOwner::Variable { name: var.name.clone(), def_scope: var.scope };
                    let read = self.read_at(value).unwrap_or(crate::model::witnesses::ReadPoint::position(value.start));
                    self.variable_keys_owner(&var.name, read, self.scope_at(value.start)?, Some(&group), module_index).or(Some(group))
                }
                WitnessPayload::Projected { base: WitnessAttachment::Expr(base), step: ProjectionStep::HashKey(key) } => {
                    let of = self.value_keys_owner_past(*base, holder, module_index, asked, through)?;
                    self.held_keys_owner_past(&of, key, module_index, asked)
                }
                _ => None,
            })
        });
        through.pop();
        owner
    }

    /// Whose keys the variable `var_text` holds at `read`, below its own
    /// group: its value's class (a row's are its result class's), the owner
    /// the syntax gives its group (a parameter's keys are the callable's
    /// input, a returned lexical's the sub's), the keys of the call it
    /// holds the value of.
    fn variable_keys_owner(
        &self,
        var_text: &str,
        read: crate::model::witnesses::ReadPoint,
        scope: ScopeId,
        group: Option<&HashKeyOwner>,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<HashKeyOwner> {
        if !var_text.is_empty() {
            let place = Place::variable(self.variable_binding_of(var_text, read.at, scope).0);
            if let Some(class) = self.subject_type_at(&place, read, module_index).and_then(|t| self.key_class_of(&t, module_index)) {
                return Some(HashKeyOwner::Class(class));
            }
        }
        if let Some(HashKeyOwner::Variable { name, def_scope }) = group {
            let given = self.symbols.named(name).iter().map(|&id| self.symbol(id)).find_map(|s| match &s.detail {
                SymbolDetail::Variable { keys_of: Some(o), .. } if s.scope == *def_scope => Some(&**o),
                _ => None,
            });
            if let Some(owner) = given {
                return Some(owner.clone());
            }
        }
        let call = self.bound_call(var_text, read.at)?;
        self.returned_keys_owner(self.refs.get(call.0 as usize)?, module_index)
    }

    /// Query-time owner for a hash-key access the build couldn't own: a key
    /// bound to its call (`RefBinding::CallArgKey`) derives `Sub { invocant
    /// class, method }` (or the column owner) from that call with the index
    /// in hand; a key read off a call's value (`RefBinding::CallValueKey`)
    /// takes the owner of what that call returns; an unowned `$v->{k}` whose variable holds a call's value
    /// takes the owner of the keys that call returns.
    pub fn deferred_hash_key_owner(
        &self,
        key_ref: &Ref,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<HashKeyOwner> {
        self.deferred_owner_past(key_ref, module_index, &mut Vec::new())
    }

    fn deferred_owner_past(
        &self,
        key_ref: &Ref,
        module_index: Option<&dyn CrossFileLookup>,
        asked: &mut HeldAsked,
    ) -> Option<HashKeyOwner> {
        let enclosing_call = match key_ref.arg_key_call() {
            Some(_) => Some(self.passed_key_call(key_ref, module_index)?),
            None => None,
        };

        // A receiver whose type keys its verbs' arguments by a row's
        // columns (`ParametricType::column_row`: a ResultSet's `search`
        // takes its row's columns): the type is the gate, the plugin names
        // the verbs, and the row class is the one the index resolves.
        // Both read only the column hash, which is POSITIONALLY the first
        // argument (`search(\%cond, \%attrs)`): the trailing `\%attrs` keys
        // (`order_by`, `rows`) are the verb's own.
        let column_place = matches!(key_ref.arg_key_place(), None | Some(0));
        if let Some(enclosing) = enclosing_call.filter(|c| column_place && matches!(c.kind, RefKind::MethodCall { .. })) {
            let verb = enclosing.unqualified_target_name(self.names());
            if let Some(owner) = self
                .method_call_invocant_type(enclosing, module_index)
                .filter(|t| self.is_column_keyed_verb(verb) && t.as_parametric().and_then(ParametricType::column_row).is_some())
                .and_then(|t| self.key_class_of(&t, module_index))
                .map(|class| HashKeyOwner::Bridged { class })
            {
                return Some(owner);
            }
        }

        // Column-keyed call arg (`$rs->search({ name => … })`, columns
        // cross-file): the key is a COLUMN of the invocant class, not a key of
        // the call's return — mint the column owner so it joins the column group.
        // Checked before the return-deref case below, which would otherwise
        // claim the same span as `Sub{class, verb}`. Gated on the key actually
        // being a column of the class (so `order_by` etc. fall through).
        if let Some(enclosing) = enclosing_call.filter(|_| column_place) {
            let verb = enclosing.unqualified_target_name(self.names());
            if self.is_column_keyed_verb(verb) {
                for class in self.receiver_classes(enclosing, module_index, ReceiverPolicy::Edge) {
                    // The class's files as a SET, this one first: a shadow in
                    // ANY overrides DBIC's verb; the column may be minted by any.
                    let mut files: Vec<std::sync::Arc<FileAnalysis>> = Vec::new();
                    if let Some(idx) = module_index {
                        files.extend(idx.visible_def_candidates(&class).iter().map(|c| idx.whole_present(c)));
                    }
                    let here = std::iter::once(self).chain(files.iter().map(|f| &**f));
                    let shadows = here.clone().any(|fa| {
                        fa.symbols.iter().any(|s| {
                            matches!(s.kind, SymKind::Sub | SymKind::Method)
                                && s.name == verb
                                && s.package.as_deref() == Some(class.as_str())
                        })
                    });
                    let is_column = !shadows
                        && here.clone().any(|fa| {
                            fa.field_projections_named(&key_ref.target_name, &class)
                                // ONLY a real `Class`-owned column (DBIC /
                                // Class::Accessor). A Moo/Corinna attr is also a
                                // field projection but its ctor key is
                                // `Sub{class,new}`-owned — leave it to the
                                // return-deref case below, which mints that.
                                .is_some_and(|p| p.has_class_key)
                        });
                    if is_column {
                        return Some(HashKeyOwner::Bridged { class });
                    }
                }
            }
        }

        // A key read off a call's value: a class instance's keys are its
        // class's (a row's are its result class's), else the keys the
        // callee returns.
        if let Some(call) = key_ref.value_key_call() {
            let class = self
                .method_call_return_type_via_bag(call.0 as usize, module_index)
                .and_then(|t| self.key_class_of(&t, module_index));
            return match class {
                Some(class) => Some(HashKeyOwner::Class(class)),
                None => self.refs.get(call.0 as usize).and_then(|c| self.returned_keys_owner(c, module_index)),
            };
        }

        // A key of the call's arguments: the callee's named input.
        if let Some(enclosing) = enclosing_call {
            return self.callee_of(enclosing, module_index).map(|c| c.input_at(self, module_index, key_ref.arg_key_place()));
        }
        // A key read off another key's value: the keys that value carries.
        if let Some(element) = key_ref.value_key_element() {
            let element = self.refs.get(element.0 as usize)?;
            let of = self.key_owner_past(element, module_index, asked)?;
            return self.held_keys_owner_past(&of, &element.target_name, module_index, asked);
        }
        let RefKind::HashKeyAccess { var_text, .. } = &key_ref.kind else { return None };
        self.variable_keys_owner(var_text, key_ref.read_point(), key_ref.scope, key_ref.hash_key_owner(), module_index)
    }

    /// Resolve the package a walk-time-unresolved bare call
    /// (no `Function` binding) actually targets, by asking which `use`d
    /// module binds the name. A bare `use Bank;` auto-imports `Bank`'s
    /// `@EXPORT` — a fact only the index knows, so the single-file walk left
    /// the call unpinned. The lazy re-resolution seam method dispatch
    /// (an unstamped `Method` binding) and deferred hash-key owners already
    /// use: where the index is in hand at query time, recover what the
    /// single-file builder couldn't. Returns the module the call resolves to,
    /// or `None` when no imported module binds the name (genuinely local /
    /// builtin / unresolved).
    pub fn deferred_call_package(
        &self,
        call_ref: &Ref,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<String> {
        if !matches!(call_ref.kind, RefKind::FunctionCall) || call_ref.binding.is_some() {
            return None;
        }
        // Qualified calls (`Foo::bar`) pin at build time; only truly-bare
        // unresolved calls reach the index.
        if split_qualified(&call_ref.target_name, self.names()).0.is_some() {
            return None;
        }
        let name = call_ref.unqualified_target_name(self.names());
        self.imported_callable(name, call_ref.span.start, module_index?).map(|(module, _)| module)
    }

    /// The cross-file-facing view of the field group at `point`: the
    /// class + bare name + which projections exist, plus the origin-file
    /// variable spellings (fields are lexical to the class block, so the
    /// variable side can ONLY live here — keys and reader calls in other
    /// files are walked by `refs_to` against the projection targets the
    /// caller mints from these facts).
    pub fn field_projections_at(&self, point: Point) -> Option<FieldProjections> {
        let g = self.field_group_at(point)?;
        Some(self.projections_of(g))
    }

    /// Mint the group by name instead of cursor — the consumer-side
    /// entry: a deferred ctor key / accessor call in another file chases
    /// its owner edge to this class's analysis and asks for the group
    /// the cursor file can't see.
    pub fn field_projections_named(&self, bare: &str, class: &str) -> Option<FieldProjections> {
        // `bare` may name the attr directly (field / ctor key / internal slot /
        // reader) OR a name-mapped accessor (`has_size` → `size`); both resolve
        // to the one group, so a consumer-side cursor on any spelling chases to
        // the same source.
        let g = self
            .attr_group_for(bare, class)
            .or_else(|| {
                self.attr_for_mapped_accessor(bare, class)
                    .and_then(|attr| self.attr_group_for(&attr, class))
            })?;
        Some(self.projections_of(g))
    }

    fn projections_of(&self, g: FieldGroup) -> FieldProjections {
        let mut variable_spans: Vec<Span> = g
            .spelling_sym
            .map(|vs| {
                self.collect_refs_for_target(vs, true, None)
                    .into_iter()
                    .map(|(span, _)| self.bare_spelling(&g, vs, span))
                    .collect()
            })
            .unwrap_or_default();
        // A `has`/column group's decl token IS its only spelling here; a
        // field-backed group's decl is the variable spelling's own token (the
        // rest of `variable_spans` are body uses), sigil-skipped like them.
        // An anonymous callable's keys are reached only from this file: no
        // cross-file member carries them, so its call sites are spellings.
        if let Some(owner @ HashKeyOwner::AnonInput { .. }) = &g.input {
            variable_spans.extend(self.input_key_sites(owner, &g.bare, None));
        }
        let mut decl_spans: Vec<Span> = g
            .spelling_sym
            .map(|vs| vec![self.bare_spelling(&g, vs, self.symbol(vs).selection_span)])
            .unwrap_or_default();
        if let Some(decl) = g.decl_span {
            variable_spans.push(decl);
            decl_spans.push(decl);
        }
        let mapped = self
            .class_projections(&g)
            .filter_map(|a| match &a.kind {
                AttrProjectionKind::Accessor { method, affix } => Some(MappedMember {
                    method: method.clone(),
                    affix: affix.clone(),
                }),
                _ => None,
            })
            .collect();
        let has_internal = self.class_projections(&g).any(|a| matches!(a.kind, AttrProjectionKind::InternalKey));
        // A `Column`-owned HashKeyDef for this attr (DBIC column / Class::Accessor)
        // — its key uses are the condition args (`search({attr=>…})`), reached via
        // the `Column` owner; the group needs a `HashKeyOfClass` member for them.
        // NOT `$row->{attr}` derefs — a column isn't a hash slot (that's why it's
        // `Column`, not `Class`), so a deref never joins.
        let has_class_key = g.attr && self.symbols.iter().any(|s| {
            matches!(s.kind, SymKind::HashKeyDef)
                && s.name == g.bare
                && matches!(
                    &s.detail,
                    SymbolDetail::HashKeyDef { owner: HashKeyOwner::Bridged { class: c }, .. } if *c == g.class
                )
        });
        FieldProjections {
            class: g.class,
            bare: g.bare,
            input: g.input,
            attr: g.attr,
            has_reader: g.has_reader,
            reader_kind: g.reader_kind,
            has_internal,
            has_class_key,
            private: g.private,
            variable_spans,
            decl_spans,
            mapped,
        }
    }

    /// Determine what kind of rename is appropriate for the cursor position.
    ///
    /// For `RenameKind::Method`, the class is mandatory (so cross-file
    /// walks don't cross-link unrelated classes that share a method
    /// name). When the invocant can't be resolved to a class, rename
    /// falls through to symbol-at resolution; if that also has no
    /// class context (orphan Sub), returns `None` — the cursor isn't
    /// on something we can safely rename.
    /// The member access whose member TOKEN the cursor is on. `ref_at` can
    /// return a `MethodCall` for a cursor anywhere in the call (its span
    /// covers the args), but only the member token names the member: a hash
    /// key in the args (`$rs->search({ order_by => 1 })`) must not hijack
    /// `search`. The token is the QUALIFIED one (`SUPER::|new`,
    /// `Foo::Bar::|m`): the user sees it as one word, while the renamable
    /// identifier stays the bare tail.
    pub fn member_token_at(&self, point: Point) -> Option<&Ref> {
        let r = self.ref_at(point)?;
        let (RefKind::MethodCall { method_name_span: span, .. }
        | RefKind::FieldAccess { member_name_span: span, .. }) = &r.kind
        else {
            return None;
        };
        let mut token = *span;
        // A construction's token is its class's spelling, already the whole
        // name span; its name is the class identity, never the token's text.
        let qual = match r.constructs() {
            true => 0,
            false => r.target_name.len().saturating_sub(r.unqualified_target_name(self.names()).len()),
        };
        token.start.column = token.start.column.saturating_sub(qual);
        contains_point(&token, point).then_some(r)
    }

    pub fn rename_kind_at(&self, point: Point, module_index: Option<&dyn CrossFileLookup>) -> Option<RenameKind> {
        if let Some(r) = self.ref_at(point) {
            match &r.kind {
                // The language owns a spelled receiver's name (`$this`).
                RefKind::Variable if r.receiver_method().is_some() => return None,
                RefKind::Variable | RefKind::ContainerAccess => return Some(RenameKind::Variable),
                // The constant it resolves to; a name nothing declares (the
                // runtime's own `PHP_EOL`) the language owns.
                RefKind::Constant => {
                    return self.free_name_declared(r, module_index).map(|q| RenameKind::Constant {
                        name: q.leaf,
                        package: (!q.namespace.is_empty()).then_some(q.namespace),
                    })
                }
                RefKind::FunctionCall | RefKind::ImportedName => {
                    // A CORE-bound ref is a builtin call keyword (`shift`,
                    // `keys`, ...). It has an identity — the in-file
                    // occurrence union serves highlights/references — but no
                    // rename: the language owns the name, and a Function
                    // target here would fan a rewrite over every builtin
                    // call site.
                    if r.resolved_package() == Some("CORE") {
                        return None;
                    }
                    if let Some(class) = self.class_named_by_call(r, module_index) {
                        return Some(RenameKind::Package(class));
                    }
                    // A qualified call (`Foo::baz()`) carries the whole path
                    // in `target_name`; the renamable identifier is the bare
                    // tail, scoped by the `Function` binding (the qualifier). When
                    // the walk left the call unresolved (a bare imported call
                    // — `use Bank;` auto-imports `@EXPORT`, invisible single-
                    // file), recover the exporting module via the index so the
                    // target scopes to the source package, not `None`.
                    let package = r
                        .resolved_package()
                        .map(str::to_string)
                        .or_else(|| self.deferred_call_package(r, module_index));
                    return Some(RenameKind::Function {
                        name: r.unqualified_target_name(self.names()).to_string(),
                        package,
                    });
                }
                RefKind::MethodCall { .. } | RefKind::FieldAccess { .. } => {
                    if self.member_token_at(point).is_some() {
                        // One class names one kind; a union member's arms are
                        // grouped by the CandidateSet, which asks per arm.
                        if let Some(class) =
                            self.receiver_classes(r, module_index, ReceiverPolicy::Navigate).single().map(str::to_string)
                        {
                            // FQ `$o->Foo::Bar::m` renames the bare `m` tail; the
                            // qualifier scopes the class (same as Function above).
                            // A construction names its class's constructor.
                            if let Some(name) = self.called_member(r, &class, module_index) {
                                return Some(RenameKind::Method {
                                    name: name.into_owned(),
                                    class,
                                    member: MemberKind::of_ref(&r.kind),
                                });
                            }
                        }
                    }
                    // Invocant unresolvable (or cursor in args) — try symbol-at
                    // fallback below; if that also has no class, bail rather
                    // than return a class-less Method rename.
                }
                // the class the token names as its file spells it: an
                // aliased import's own leaf is the imported class, not
                // whatever the leaf would resolve to elsewhere in the file
                RefKind::PackageRef => {
                    return Some(RenameKind::Package(self.spelled_identity(r)))
                }
                RefKind::HashKeyAccess { .. } => return Some(RenameKind::HashKey(r.target_name.clone())),
                RefKind::DispatchCall { .. } if r.handler_owner().is_some() => {
                    let owner = r.handler_owner().unwrap();
                    // A dispatch name spelled via a variable (`my $e = 'x';
                    // $obj->on($e)`) has no literal token to rewrite — the
                    // cursor sits on the variable, so rename the variable, not
                    // the event. A literal site carries no co-located Variable
                    // ref, so this only diverts the folded case.
                    if self.refs.iter().any(|o| {
                        matches!(o.kind, RefKind::Variable | RefKind::ContainerAccess)
                            && contains_point(&o.span, point)
                    }) {
                        return Some(RenameKind::Variable);
                    }
                    return Some(RenameKind::Handler {
                        owner: owner.clone(),
                        name: r.target_name.clone(),
                        qualifier: r.handler_key().and_then(|k| k.qualifier).map(str::to_string),
                    });
                }
                // Unresolved DispatchCall — owner couldn't be determined
                // at build time, so rename can't safely scope.
                RefKind::DispatchCall { .. } => return None,
            }
        }
        if let Some(sym) = self.symbol_at(point) {
            if NameTable::Constant.holds(sym) {
                return Some(RenameKind::Constant { name: sym.name.clone(), package: sym.package.clone() });
            }
            return match sym.kind {
                SymKind::Variable | SymKind::Field => Some(RenameKind::Variable),
                SymKind::Sub => Some(RenameKind::Function {
                    name: sym.name.clone(),
                    // Pack analyses attribute namespaces partially (macro-
                    // guarded opens desync the sticky context) — recover the
                    // def's namespace positionally so `detail::f` and
                    // `fmt::f` mint distinct targets. Perl attribution is
                    // total (closure empty → untouched).
                    package: sym.package.clone().or_else(|| {
                        (!self.pack.include_closure.is_empty())
                            .then(|| self.enclosing_package_of(&sym.span))
                            .flatten()
                    }),
                }),
                SymKind::Method => {
                    let class = sym.package.clone()?;
                    Some(RenameKind::Method {
                        name: sym.name.clone(),
                        class,
                        member: Some(MemberKind::of_symbol(sym)),
                    })
                }
                SymKind::Package | SymKind::Class => Some(RenameKind::Package(sym.name.clone())),
                SymKind::Handler => {
                    if let SymbolDetail::Handler { owner, qualifier, .. } = &sym.detail {
                        Some(RenameKind::Handler {
                            owner: owner.clone(),
                            name: sym.name.clone(),
                            qualifier: qualifier.as_ref().and_then(|q| self.handler_qualifier(q, module_index)),
                        })
                    } else { None }
                }
                // A hash-key def with no field group (a return-hash key, the
                // `return { host => 1 }` shape) — `field_group_at` already
                // claimed the constructor/`has` cases ahead of us. The owner
                // recovers from `hash_key_owner_at`, so resolve_symbol's
                // `HashKey` arm mints the same `HashKeyOfSub`/`HashKeyOfClass`
                // target a `$result->{key}` access would, making def→accesses
                // symmetric with access→def.
                SymKind::HashKeyDef => Some(RenameKind::HashKey(sym.name.clone())),
                _ => None,
            };
        }
        None
    }

    /// If the cursor sits on an `our` (package-global) variable — its decl, an
    /// unqualified read that resolves to it, or a qualified `$Pkg::var` access
    /// — return `(package, sigil-name)` (e.g. `("Cfg", "$debug")`). `None` for
    /// lexical `my` vars (single-file) and non-variables. Drives the cross-file
    /// `PackageVar` rename target: a package global is reachable everywhere as
    /// `$Pkg::var`, so renaming it is a cross-file refactor, where a lexical
    /// `my` stays the single-file `Local` path.
    pub fn package_var_at(&self, point: Point) -> Option<(String, String)> {
        if let Some(r) = self.ref_at(point) {
            if matches!(r.kind, RefKind::Variable | RefKind::ContainerAccess) {
                // Qualified `$Pkg::var` — the package is explicit in the token.
                if let Some((pkg, name)) = r.qualified_var_target(self.names()) {
                    return Some((pkg.to_string(), name));
                }
                // Unqualified — a package var only if it resolves to an `our`.
                let sym = r
                    .resolved_symbol()
                    .map(|id| self.symbol(id))
                    .or_else(|| self.resolve_variable(&r.target_name, point));
                if let Some(s) = sym {
                    if matches!(s.detail, SymbolDetail::Variable { decl_kind, .. } if decl_kind.is_package_global()) {
                        return Some((s.package.clone()?, s.name.clone()));
                    }
                }
            }
        }
        if let Some(s) = self.symbol_at(point) {
            if matches!(s.detail, SymbolDetail::Variable { decl_kind, .. } if decl_kind.is_package_global()) {
                return Some((s.package.clone()?, s.name.clone()));
            }
        }
        None
    }

    /// Scope-aware rename for a sub/method: matches decls + both
    /// call shapes that resolve to this (scope, name) pair.
    ///
    ///   * decl walk — `Sub`/`Method` symbols whose `package == scope`
    ///   * FunctionCall refs whose `resolved_package == scope`
    ///   * MethodCall refs whose `invocant_class == scope`
    ///
    /// The two call shapes both resolve to the same underlying sub:
    /// `package Foo; sub run {}` is callable as `run()` OR
    /// `$self->run()` OR `Foo::run()`. A rename must rewrite every
    /// shape, and must NOT rewrite same-named subs/methods in other
    /// packages. When `scope == None`, matches top-level/script subs
    /// with no package; FunctionCall refs whose resolver didn't pin
    /// a package match those. MethodCall refs always need a class —
    /// `None` scope never matches them.
    ///
    /// Single-file rename primitive: exact-match on `scope`, no
    /// inheritance fan-out. Cross-file callers go through `refs_to`
    /// (which calls `member_rename_chain` for MethodCall fan-out) and
    /// convert `RefLocation`s to edits directly.
    #[allow(dead_code)]
    fn rename_callable_in_scope(
        &self,
        old_name: &str,
        scope: &Option<String>,
        new_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<(Span, String)> {
        let mut edits = Vec::new();
        for sym in &self.symbols {
            if sym.name != old_name { continue; }
            if !matches!(sym.kind, SymKind::Sub | SymKind::Method) { continue; }
            if sym.package != *scope { continue; }
            edits.push((sym.selection_span, new_name.to_string()));
        }
        for r in self.refs() {
            if r.target_name != old_name { continue; }
            match &r.kind {
                RefKind::FunctionCall | RefKind::ImportedName => {
                    if r.resolved_package() == scope.as_deref() {
                        edits.push((r.span, new_name.to_string()));
                    }
                }
                RefKind::MethodCall { method_name_span, .. }
                | RefKind::FieldAccess { member_name_span: method_name_span, .. } => {
                    // Member refs target a class — `None` scope
                    // doesn't reach members.
                    if scope.as_deref().is_some_and(|wanted| {
                        self.receiver_classes(r, module_index, ReceiverPolicy::Navigate).contains(wanted)
                    }) {
                        edits.push((*method_name_span, new_name.to_string()));
                    }
                }
                _ => {}
            }
        }
        edits
    }

    /// Package-scoped sub rename. Single-file; callers that need
    /// cross-file fan-out (including inheritance) go through `refs_to`
    /// with `RoleMask::EDITABLE`. Tested by single-file rename pins.
    #[allow(dead_code)]
    pub fn rename_sub_in_package(
        &self,
        old_name: &str,
        package: &Option<String>,
        new_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<(Span, String)> {
        self.rename_callable_in_scope(old_name, package, new_name, module_index)
    }

    /// Class-scoped method rename. Single-file; callers that need
    /// cross-file fan-out (including inheritance) go through `refs_to`
    /// with `RoleMask::EDITABLE`. Tested by single-file rename pins.
    #[allow(dead_code)]
    pub fn rename_method_in_class(
        &self,
        old_name: &str,
        class: &str,
        new_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<(Span, String)> {
        self.rename_callable_in_scope(old_name, &Some(class.to_string()), new_name, module_index)
    }

    /// Find all occurrences of a package name (def + refs + use statements) for cross-file rename.
    #[allow(dead_code)]
    pub fn rename_package(&self, old_name: &str, new_name: &str) -> Vec<(Span, String)> {
        let mut edits = Vec::new();
        for sym in &self.symbols {
            if sym.name == old_name && matches!(sym.kind, SymKind::Package | SymKind::Class | SymKind::Module) {
                edits.push((sym.selection_span, new_name.to_string()));
            }
        }
        for r in self.refs() {
            if r.target_name == old_name && matches!(r.kind, RefKind::PackageRef) {
                edits.push((r.span, new_name.to_string()));
            }
        }
        edits
    }

}
