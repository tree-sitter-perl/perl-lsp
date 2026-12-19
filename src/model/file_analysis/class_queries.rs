//! Class/member query methods: method return types, member completion
//! surfaces, field/enum domains, package context.

use super::*;

impl FileAnalysis {
    /// What this file states `Symbol(sym_id)` returns at this arity, no
    /// other file consulted: the Surface's `ret`, the resolver's descent
    /// and the cross-file chase read the file as written. A reader that
    /// wants the answer asks `symbol_return_type_via_bag_ctx` with its
    /// index, since a chain through another file answers only there.
    pub(crate) fn symbol_return_type_stated(
        &self,
        sym_id: SymbolId,
        arg_count: Option<usize>,
    ) -> Option<InferredType> {
        self.symbol_return_type_via_bag_ctx(sym_id, arg_count, None)
    }

    /// The edit that imports `fq` for a use at `row`: the pack's
    /// `import_template` inserted after the last import row above the site,
    /// else after the package/namespace line, else after the preamble —
    /// `(insertion point, text)`. `None` when the pack has no import form.
    pub fn import_edit_for(&self, fq: &str, row: usize) -> Option<(Point, String)> {
        let template = self.pack.import_template.as_str();
        if template.is_empty() {
            return None;
        }
        let (line, lead) = match self.pack.import_insertion_line(row) {
            Some(l) => (l, ""),
            None => {
                let after_package = self
                    .symbols()
                    .iter()
                    .filter(|s| matches!(s.kind, SymKind::Package) && s.selection_span.start.row < row)
                    .map(|s| s.selection_span.end.row + 1)
                    .max();
                match after_package {
                    Some(l) => (l, "\n"),
                    None => (self.pack.preamble_end.map_or(1, |r| r + 1), "\n"),
                }
            }
        };
        let stmt = template.replace("{}", fq);
        Some((Point { row: line, column: 0 }, format!("{lead}{stmt}")))
    }

    /// As `symbol_return_type_stated`, but with a `ModuleIndex` so the
    /// reducer chase can cross module boundaries — the sub's body may return
    /// a value typed by a cross-file method chain (`my $m = Foo->new->bar; …;
    /// return $m`). Without the index that chain dies at the boundary and the
    /// return type comes back `None`. Pass the index whenever the query has
    /// one (hover/completion against a cached module); the bare wrapper above
    /// keeps `None` for the many call sites that don't.
    pub(crate) fn symbol_return_type_via_bag_ctx(
        &self,
        sym_id: SymbolId,
        arg_count: Option<usize>,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        // Default receiver = `ClassName(class)` so the writer's
        // `Receiver` placeholder evaluates to the natural fluent
        // answer at sym-introspection time.
        let receiver = self
            .symbols
            .get(sym_id.0 as usize)
            .and_then(|s| s.package.clone())
            .map(InferredType::ClassName);
        self.symbol_return_type_with_receiver(sym_id, arg_count, module_index, receiver)
    }

    /// What this file states a symbol returns (`symbol_return_type_stated`),
    /// and where answering it would leave the file: the other files' members
    /// and functions the answer reads, sorted. A callee switched in the body
    /// changes the second half even when neither answer is known here.
    pub(crate) fn symbol_return_stated_with_exits(
        &self,
        sym_id: SymbolId,
    ) -> (Option<InferredType>, Vec<crate::model::witnesses::Exit>) {
        let receiver = self
            .symbols
            .get(sym_id.0 as usize)
            .and_then(|s| s.package.clone())
            .map(InferredType::ClassName);
        self.symbol_return_query(sym_id, None, None, receiver, true)
    }

    /// `symbol_return_type_via_bag_ctx` called on `receiver`.
    pub(crate) fn symbol_return_type_with_receiver(
        &self,
        sym_id: SymbolId,
        arg_count: Option<usize>,
        module_index: Option<&dyn CrossFileLookup>,
        receiver: Option<InferredType>,
    ) -> Option<InferredType> {
        self.symbol_return_query(sym_id, arg_count, module_index, receiver, false).0
    }

    fn symbol_return_query(
        &self,
        sym_id: SymbolId,
        arg_count: Option<usize>,
        module_index: Option<&dyn CrossFileLookup>,
        receiver: Option<InferredType>,
        with_exits: bool,
    ) -> (Option<InferredType>, Vec<crate::model::witnesses::Exit>) {
        use crate::model::witnesses::{
            FrameworkFact, ReducedValue, ReducerQuery, ReducerRegistry,
            WitnessAttachment,
        };
        let att = WitnessAttachment::Symbol(sym_id);
        let reg = ReducerRegistry::with_defaults();
        // Where the answer leaves the file is asked of the index even when
        // none is in reach: a withheld one logs each question.
        let ctx = match (with_exits, module_index) {
            (true, None) => self.bag_context_reading(crate::model::witnesses::IndexReads::withheld()),
            _ => self.bag_context(module_index),
        };
        // Default the arity hint from the sym's own param count when
        // the caller didn't supply one — the sym's params count IS its
        // native arity. Mojo writer (params=1) answers its
        // `(AtLeast(1), Receiver)` arm, getter (params=0) its
        // `(Empty, Concrete(_))` arm. Without this a writer's
        // UnionOnArgs would be unmatched at a None hint (AtLeast(1)
        // doesn't match None) and the query would silently return None.
        let resolved_arity = arg_count.map(|n| n as u32).or_else(|| {
            self.symbols
                .get(sym_id.0 as usize)
                .and_then(|s| match &s.detail {
                    SymbolDetail::Sub { params, .. } => Some(params.len() as u32),
                    _ => None,
                })
        });
        let q = ReducerQuery::new(&att, FrameworkFact::Plain, Some(&ctx))
            .with_arity(resolved_arity)
            .with_receiver(receiver);
        let (out, exits) = match with_exits {
            true => reg.query_with_exits(&self.witnesses, &q),
            false => (reg.query(&self.witnesses, &q), Vec::new()),
        };
        match out {
            ReducedValue::Type(t) => (Some(t), exits),
            ReducedValue::FactMap(_) | ReducedValue::Effects(_) | ReducedValue::None => (None, exits),
        }
    }

    /// Find a method's return type within a class/package, walking
    /// inheritance. Thin wrapper that queries the bag's class-keyed
    /// `Member{package, method}` attachment with the caller's
    /// `arg_count` as arity hint. Inheritance composes through
    /// `package_parents` (carried in `BagContext`); cross-file
    /// classes resolve via `module_index`. No procedural ancestor
    /// walk; no procedural overload picking — the registry's
    /// `ReturnExprReducer` claims `Member + ReturnExpr` and
    /// the structural-walk code in `query_rec` handles MRO.
    pub(crate) fn find_method_return_type(
        &self,
        class_name: &str,
        method_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
        arg_count: Option<usize>,
    ) -> Option<InferredType> {
        // Default receiver = `ClassName(class_name)` so that
        // `ReturnExpr::Receiver` evaluates correctly for class-keyed
        // method-return queries that don't have a specific
        // call-site invocant — Mojo `has 'title'` writer's
        // Receiver evaluates to ClassName(Bar), DBIC `find`'s
        // RowOf(Receiver) wraps the Parametric (when one is
        // supplied via the `arg_count` Some path elsewhere). Same
        // policy as `query_sub_return_type`'s class-fallback rule.
        self.method_return_type_on(
            class_name,
            &InferredType::ClassName(class_name.to_string()),
            method_name,
            module_index,
            arg_count,
        )
    }

    /// `find_method_return_type` with the receiver's FULL value threaded
    /// into the `Member` query — the receiver-relative shapes
    /// (`ReturnExpr::Receiver`, `Operator(RowOf/ParamOf)`) substitute the
    /// rich value (`Parametric(Instance { args })`) rather than a bare
    /// class projection. Callers with a value in hand pass it here (via
    /// `member_value_type` / `dispatch_of`); the string-keyed wrapper
    /// above defaults the receiver to the class identity.
    pub(crate) fn method_return_type_on(
        &self,
        class_name: &str,
        receiver: &InferredType,
        method_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
        arg_count: Option<usize>,
    ) -> Option<InferredType> {
        use crate::model::witnesses::{
            FrameworkFact, ReducedValue, ReducerQuery, ReducerRegistry,
            WitnessAttachment,
        };
        let framework = self.package_framework(class_name).unwrap_or(FrameworkFact::Plain);
        let att = WitnessAttachment::returns_of(class_name.to_string(), method_name.to_string());
        let ctx = self.bag_context(module_index);
        let q = ReducerQuery::new(&att, framework, Some(&ctx))
            .with_arity(arg_count.map(|n| n as u32))
            .with_receiver(Some(receiver.clone()))
            .with_args(crate::model::witnesses::CallArgs::passed(Vec::new()));
        let reg = ReducerRegistry::with_defaults();
        match reg.query(&self.witnesses, &q) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::FactMap(_) | ReducedValue::Effects(_) | ReducedValue::None => None,
        }
    }

    /// Format a method completion detail string, appending return type if known.
    pub(super) fn method_detail(
        &self,
        class_name: &str,
        method_name: &str,
        defining_class: Option<&str>,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> String {
        let base = if let Some(dc) = defining_class {
            if dc != class_name {
                format!("{} (from {})", class_name, dc)
            } else {
                class_name.to_string()
            }
        } else {
            class_name.to_string()
        };
        if let Some(ref rt) = self.find_method_return_type(class_name, method_name, module_index, None).filter(InferredType::is_known) {
            // `opaque_return` lets the declaring plugin say "this chain
            // link is internal plumbing — don't render the class name OR
            // the return type". The chain still resolves; the user just
            // doesn't see the proxy-class path at every completion detail.
            //
            // Check both the context class AND the defining class: the
            // plugin declares opacity on the symbol where the method
            // LIVES, which is the defining class during a cross-class
            // walk (e.g. Users inheriting the helper from
            // Mojolicious::Controller).
            let opaque = self.method_opaque_return_cross_file(class_name, method_name, module_index)
                || defining_class.is_some_and(|dc| {
                    self.method_opaque_return_cross_file(dc, method_name, module_index)
                });
            if opaque {
                return String::new();
            }
            format!("{} → {}", base, self.render_type(&rt))
        } else {
            base
        }
    }

    /// Does the Method/Sub `method_name` on `class_name` opt out of
    /// rendering its return type at call sites? Plugin-declared via
    /// `opaque_return` on the symbol's detail. Walks both local
    /// symbols and any cross-file modules that emit content on the
    /// class (plugin helpers land in the file where the registration
    /// runs, not in the target class's own module).
    fn method_opaque_return(&self, class_name: &str, method_name: &str) -> bool {
        let check = |sym: &Symbol| -> bool {
            if sym.name != method_name { return false; }
            if !matches!(sym.kind, SymKind::Sub | SymKind::Method) { return false; }
            if sym.package.as_deref() != Some(class_name) { return false; }
            matches!(&sym.detail, SymbolDetail::Sub { opaque_return: true, .. })
        };
        for sym in &self.symbols {
            if check(sym) { return true; }
        }
        false
    }

    /// Cross-file-aware variant: used by `method_detail` during
    /// completion to decide whether to suppress the proxy chain in
    /// the detail string, even when the declaring plugin emitted the
    /// method from another file. Same contract as
    /// `method_opaque_return` otherwise.
    fn method_opaque_return_cross_file(
        &self,
        class_name: &str,
        method_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> bool {
        if self.method_opaque_return(class_name, method_name) {
            return true;
        }
        let Some(idx) = module_index else { return false };
        let mut found = false;
        idx.for_each_entity_bridged_to_named(class_name, method_name, &mut |_mod, _cached, sym| {
            use std::ops::ControlFlow;
            if sym.name != method_name {
                return ControlFlow::Continue(());
            }
            if !matches!(sym.kind, SymKind::Sub | SymKind::Method) {
                return ControlFlow::Continue(());
            }
            if matches!(&sym.detail, SymbolDetail::Sub { opaque_return: true, .. }) {
                found = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
        found
    }

    /// The members a receiver offers, `members_of` completing one class:
    /// those every class it may be offers (the first class's candidate
    /// kept), so an accepted name dispatches whichever the value is.
    pub fn shared_members(
        &self,
        classes: &ReceiverClasses,
        members_of: impl Fn(&str) -> Vec<CompletionCandidate>,
    ) -> Vec<CompletionCandidate> {
        shared_candidates(classes.iter().map(members_of))
    }

    /// Complete methods for a known class name, walking the inheritance chain.
    pub fn complete_methods_for_class(
        &self,
        class_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<CompletionCandidate> {
        let mut candidates = Vec::new();
        let mut seen_names: HashSet<String> = HashSet::new();

        // Check for class definition → implicit new
        for sym in &self.symbols {
            if matches!(sym.kind, SymKind::Class) && sym.name == class_name {
                candidates.push(CompletionCandidate {
                    label: "new".to_string(),
                    kind: SymKind::Method,
                    is_static: false,
                    detail: Some(self.method_detail(class_name, "new", None, module_index)),
                    insert_text: None,
                    sort_priority: PRIORITY_LOCAL,
                    additional_edits: vec![],
                import_fact: None,
                display_override: None,
                // the class this file declares constructs through it
                member_rank: MemberPlace { declared: FileRole::Workspace, depth: 0 }.rank(SymbolFlags::empty()),
                });
                seen_names.insert("new".to_string());
                break;
            }
        }

        // Collect methods from this class and all ancestors. No Perl symbol
        // is private or protected, so the site outside every class names
        // them all.
        self.collect_ancestor_methods(class_name, module_index, &mut candidates, &mut seen_names, &NamingSite::outside(), None, false);

        candidates
    }

    /// Whether `sym` is a member of namespace `space` (`None`: of any).
    pub(super) fn lives_in(&self, sym: &Symbol, space: Option<NamespaceId>) -> bool {
        space.is_none_or(|s| self.member_spaces().of_decl(sym.kind, sym.member_space) == s)
    }

    /// Push a class's DATA fields (class-body `Variable`/`Field` members,
    /// not method locals — anchored on the method-declaration scope) into
    /// `candidates`, deduped by `seen`. Called per-class in the ancestor
    /// walk: on `self` for local classes, on a cached module's analysis
    /// for cross-file ones.
    /// A `spelled` namespace's members are labelled as declared
    /// (`Symbol::offered_as`).
    fn collect_class_fields(
        &self,
        cls: &str,
        candidates: &mut Vec<CompletionCandidate>,
        seen: &mut HashSet<String>,
        site: &NamingSite,
        space: Option<NamespaceId>,
        spelled: bool,
        place: MemberPlace,
    ) {
        let class_body = self
            .symbols
            .iter()
            .find(|s| {
                matches!(s.kind, SymKind::Sub | SymKind::Method) && self.symbol_in_class(s.id, cls)
            })
            .map(|m| m.scope);
        // A bodiless method DECLARATION (`void f(int arg1, int arg2);`) or a
        // function-pointer typedef (`using F = void(*)(void* arg1)`) carries no
        // `@scope.sub` body, so its parameters land directly on the class body
        // scope with the sticky class package — indistinguishable from a data
        // member by scope/kind alone (they're `Variable`, like inline-union
        // members we DO want). A parameter's selection span sits inside a
        // recorded parameter-list region; that's the value-borne discriminator
        // (same idiom the use-after-move param check uses).
        let contains = |outer: &Span, inner: &Span| {
            (outer.start.row, outer.start.column) <= (inner.start.row, inner.start.column)
                && (inner.end.row, inner.end.column) <= (outer.end.row, outer.end.column)
        };
        // An instance's slots first, as member access reads them.
        for sym in &self.symbols {
            if self.slot_class_of(sym) == Some(cls) && self.lives_in(sym, space) && seen.insert(sym.name.clone()) {
                candidates.push(CompletionCandidate {
                    label: sym.offered_as(spelled),
                    kind: sym.kind,
                    is_static: false,
                    detail: None,
                    insert_text: None,
                    sort_priority: PRIORITY_LOCAL,
                    additional_edits: vec![],
                    import_fact: None,
                    display_override: None,
                    member_rank: place.rank(sym.flags),
                });
            }
        }
        for sym in &self.symbols {
            if matches!(sym.kind, SymKind::Variable | SymKind::Field)
                && self.symbol_in_class(sym.id, cls)
                // A Field is class content BY KIND — extraction only mints it
                // for real data members, and constructor promotion (php
                // `__construct(public string $name)`) legitimately declares
                // one inside a parameter list, so the locals gates below
                // apply to Variables only.
                && (matches!(sym.kind, SymKind::Field)
                    || (!self
                        .pack
                        .param_regions
                        .iter()
                        .any(|pr| contains(pr, &sym.selection_span))
                        // the class body itself, or a nested container body
                        // inside it (an inline union's members complete flat
                        // on the struct) — but never a method body (its
                        // locals carry the sticky class package too; the Sub
                        // boundary is what marks them locals).
                        && class_body.is_none_or(|cb| {
                            self.scope_chain(sym.scope).contains(&cb)
                                && !self.scope_within_sub_body(sym.scope)
                        })))
                && !sym.flags.contains(SymbolFlags::RECEIVER)
                // an anonymous container (`(union)`) is structure, not an
                // addressable member
                && !sym.flags.contains(SymbolFlags::ANONYMOUS)
                && site.may_name(sym.flags, cls)
                && self.lives_in(sym, space)
                && seen.insert(sym.name.clone())
            {
                candidates.push(CompletionCandidate {
                    label: sym.offered_as(spelled),
                    kind: sym.kind,
                    is_static: sym.flags.contains(SymbolFlags::STATIC),
                    detail: None,
                    insert_text: None,
                    sort_priority: PRIORITY_LOCAL,
                    additional_edits: vec![],
                    import_fact: None,
                    display_override: None,
                    member_rank: place.rank(sym.flags),
                });
            }
        }
        // Class constants and enum cases (`SymKind::Enumerator`, the
        // extraction's "const"/"enumerator" flattened): `self::LIMIT`,
        // `Level::Debug` — members a scoped access completes, under the
        // same access gate.
        for sym in &self.symbols {
            if matches!(sym.kind, SymKind::Enumerator)
                && self.symbol_in_class(sym.id, cls)
                && site.may_name(sym.flags, cls)
                && self.lives_in(sym, space)
                && seen.insert(sym.name.clone())
            {
                candidates.push(CompletionCandidate {
                    label: sym.offered_as(spelled),
                    kind: sym.kind,
                    is_static: sym.flags.contains(SymbolFlags::STATIC),
                    detail: None,
                    insert_text: None,
                    sort_priority: PRIORITY_LOCAL,
                    additional_edits: vec![],
                    import_fact: None,
                    display_override: None,
                    member_rank: place.rank(sym.flags),
                });
            }
        }
    }

    /// Members (methods + data fields) of a class for pack-language member
    /// completion (`obj.` / `obj->`). Unlike `complete_methods_for_class`
    /// (Perl-shaped: methods + a synthesized `new`), this includes data
    /// fields and mints no constructor — C++/Python member access lists
    /// the real members. Methods (and inherited ones) come from the shared
    /// ancestor walk; fields are this class's `Variable`/`Field` symbols.
    /// `requesting_class` is the class the completion CURSOR is lexically
    /// inside (`None` from free-standing code) — the access gate: a private
    /// member offers only inside its own class, a protected one inside its
    /// class or a descendant. A caller with no cursor context passes `None`
    /// and safely under-offers to "public only".
    ///
    /// `offers` is what the access reaches (`None`: every namespace the
    /// language declares). Each namespace is gathered on its own, so a child
    /// shadows its parent's member of one name within a namespace and
    /// php's `count()` and `$count` are two members. In a `forward`
    /// namespace an instance member is offered only where the call would
    /// run on the object the cursor's code runs on (`on_receiver`, and
    /// `class_name` is its class or an ancestor): elsewhere PHP's
    /// `Foo::m()` on an instance method is an Error. A shadowing instance
    /// member hides its parent's static one there too, as the call would
    /// reach it.
    pub fn complete_members_for_class(
        &self,
        class_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
        requesting_class: Option<&str>,
        on_receiver: bool,
        offers: Option<MemberReach>,
    ) -> Vec<CompletionCandidate> {
        let mut candidates = Vec::new();
        let site = NamingSite::in_class(self, requesting_class, module_index);
        let reaches_instance = on_receiver && site.in_lineage(class_name);
        let declared = (0..self.member_spaces().names.len()).filter_map(|i| u8::try_from(i).ok()).map(NamespaceId);
        for id in declared.filter(|s| offers.is_none_or(|o| o.spaces.contains(*s))) {
            let mut seen: HashSet<String> = HashSet::new();
            let space = Some(id);
            let spelled = offers.is_some_and(|o| o.spelled.contains(id));
            let from = candidates.len();
            self.collect_ancestor_methods(class_name, module_index, &mut candidates, &mut seen, &site, space, spelled);
            // Data members from this class AND its ancestors. A field lives in
            // its class body scope (or a nested container body — inline unions);
            // a Variable inside a Sub-kind scope is a local/param. Anchored on
            // where each class's methods are declared — that IS the body scope,
            // whichever node carries it.
            self.for_each_ancestor_class_at_depth(class_name, module_index, |cls, depth| {
                let here = MemberPlace { declared: FileRole::Workspace, depth };
                self.collect_class_fields(cls, &mut candidates, &mut seen, &site, space, spelled, here);
                // a class defined in ANOTHER file — pull its fields from the
                // cached module so cross-file member completion is complete
                // (methods already cross via collect_ancestor_methods).
                if let Some(mi) = module_index {
                    // Every file declaring `cls` — fields of a reopened class
                    // live across the set (`seen` dedups).
                    for cached in mi.visible_def_candidates(cls) {
                        let there = MemberPlace::in_file(module_index, &cached.path, depth);
                        mi.whole_present(&cached).collect_class_fields(
                            cls, &mut candidates, &mut seen, &site, space, spelled, there,
                        );
                    }
                }
                std::ops::ControlFlow::Continue(())
            });
            if offers.is_some_and(|o| o.forward.contains(id)) && !reaches_instance {
                let mut gathered = candidates.split_off(from);
                gathered.retain(|c| c.is_static);
                candidates.append(&mut gathered);
            }
        }
        candidates
    }

    /// The union container symbol whose body scope declares `sym`, if any —
    /// the symbol carrying the "union" attribute (a named union type, a named
    /// field-union, or a synthetic `(union)` container) whose span holds the
    /// member's declaring scope. Value-borne identification: the attribute is
    /// stamped at extraction; no name/shape test here.
    pub fn union_container_of(&self, sym: &Symbol) -> Option<&Symbol> {
        let sc = self.scope(sym.scope);
        let contains = |o: &Span, i: &Span| {
            (o.start.row, o.start.column) <= (i.start.row, i.start.column)
                && (i.end.row, i.end.column) <= (o.end.row, o.end.column)
        };
        self.symbols.iter().find(|c| {
            c.id != sym.id
                && c.flags.contains(SymbolFlags::UNION)
                && Some(c.scope) == sc.parent
                && contains(&c.span, &sc.span)
        })
    }

    /// The other members overlaying `sym`'s storage — Variables sharing its
    /// union body scope, rendered `name: type` (bare name when untyped).
    /// `None` when `sym` isn't a union member.
    pub fn union_overlay(&self, sym: &Symbol, idx: Option<&dyn CrossFileLookup>) -> Option<Vec<String>> {
        self.union_container_of(sym)?;
        Some(
            self.symbols
                .iter()
                .filter(|s| {
                    s.id != sym.id
                        && s.scope == sym.scope
                        && matches!(s.kind, SymKind::Variable | SymKind::Field)
                })
                .map(|s| {
                    match self.inferred_type_via_bag_ctx(&s.name, crate::model::witnesses::ReadPoint::position(s.span.end), idx) {
                        Some(ty) => format!("{}: {}", s.name, s.display_type(&ty)),
                        None => s.name.clone(),
                    }
                })
                .collect(),
        )
    }

    /// The declared type of data field `field` on `class` (or an ancestor) —
    /// a member's type for pack-language member-access COMPLETION chains
    /// (`a.b.`, cursor-time, where no ref exists yet). Resolves through the
    /// shared `resolve_method_in_ancestors` walk and reads the type from the
    /// field's OWNING analysis — so a cross-file field's type resolves, not
    /// just a local one.
    pub fn field_type_on_class(
        &self,
        class: &str,
        field: &str,
        module_index: Option<&dyn CrossFileLookup>,
        want: MemberKind,
    ) -> Option<InferredType> {
        match self.resolve_member_in_ancestors(class, field, module_index, want)? {
            MethodResolution::Local { sym_id, .. } => {
                let sym = self.symbol(sym_id);
                // A stored member's value; a callable the ask reached has none.
                if MemberKind::of_symbol(sym).mode != MemberMode::Value {
                    return None;
                }
                self.subject_type_at(&self.declared_place(sym_id), crate::model::witnesses::ReadPoint::position(sym.span.end), module_index)
            }
            MethodResolution::CrossFile { class, .. } => {
                let idx = module_index?;
                // Whichever of `class`'s candidate files holds the field.
                // The field's type lives in the OWNING file's bag; the symbol
                // scan needs symbols too; take the whole view.
                // Legal namespaces first, the illegal ones only as the
                // fallback, as the resolution walks.
                let candidates = idx.visible_def_candidates(&class);
                std::iter::once(want.legal()).chain(want.illegal_only()).find_map(|ask| {
                    candidates.iter().find_map(|cached| {
                        let full = idx.whole_present(cached);
                        let sym = full.symbols.iter().find(|s| {
                            matches!(s.kind, SymKind::Variable | SymKind::Field)
                                && ask.admits_decl(s.kind, s.member_space, full.member_spaces())
                                && s.name == field
                                && s.package.as_deref() == Some(class.as_str())
                                && full.symbol_is_class_content(s)
                        })?;
                        full.subject_type_at(&full.declared_place(sym.id), crate::model::witnesses::ReadPoint::position(sym.span.end), None)
                    })
                })
            }
        }
    }

    /// Member writes made where the member may not be set. The rule, in
    /// one place: a member's `SymbolFlags::set_scope` says what code may
    /// write it — a closure written in a method counts as that method's
    /// class — so a write from code outside it fails at runtime
    /// (`MisplacedWriteKind::OutsideClass` / `OutsideFamily`). A write-once
    /// (`READONLY`) member is set by a constructor, so a write its class
    /// family makes where no constructor encloses it is
    /// `OutsideConstructor`, unless the write only fills an unset member
    /// (`AccessKind::WriteIfUnset`, or one its state says is unset): a lazy
    /// initialisation; and one it makes where its state says the member is
    /// surely set already is `AlreadySet`. A site is
    /// reported only when every class its receiver may be resolves the
    /// member to a declaration that finds it misplaced: an untyped
    /// receiver, or one arm that may be written there, is no finding.
    // TODO(get-visibility-diagnostic): private/protected access from outside its scope, under its own code (docs/prompt-php-member-access-residuals.md).
    pub fn misplaced_member_writes(&self, module_index: Option<&dyn CrossFileLookup>) -> Vec<MisplacedWrite> {
        let mut out = Vec::new();
        // One naming site per writing class: its lineage is walked once.
        let mut sites: HashMap<Option<&str>, NamingSite> = HashMap::new();
        // TODO(unseen-member-writes): element, by-reference and destructuring writes mint no write ref (docs/prompt-php-member-access-residuals.md).
        for r in self.refs().iter() {
            if !r.access.is_write() || MemberKind::of_ref(&r.kind).map(|k| k.mode) != Some(MemberMode::Value) {
                continue;
            }
            let Some(site) = r.member_site() else { continue };
            // TODO(closure-bind-scope): a closure bound to another class runs with that class's access (docs/prompt-php-member-access-residuals.md).
            let writer = self.package_at(site.name_span.start);
            // A trait's code runs as whichever class composes it, a class
            // the site cannot name.
            if writer.is_some_and(|w| self.declares_class_with(w, SymbolFlags::TRAIT)) {
                continue;
            }
            let arms = self.receiver_classes(r, module_index, ReceiverPolicy::Stated);
            if arms.is_empty() {
                continue;
            }
            // What the member holds where it is written, where its place
            // has a state (`FileAnalysis::member_states`). One that holds
            // nothing (`??=` fills only that, or a guard proves it unset)
            // is initialised; one that surely holds a value is set again,
            // which fails at runtime. A value nothing typed says neither.
            let held = r.access_place().and_then(|place| self.place_type_at(place, r.read_point_at(site.name_span.start), module_index));
            let lazy = r.access == AccessKind::WriteIfUnset || held == Some(InferredType::Undef);
            let set = !lazy && held.is_some_and(|t| t.is_known() && !t.may_be_undef());
            let in_constructor = self.scope_chain(r.scope).iter().any(|&sc| {
                self.scope(sc)
                    .owner
                    .is_some_and(|sym| self.symbol(sym).flags.contains(SymbolFlags::CONSTRUCTOR))
            });
            let member = r.unqualified_target_name(self.names());
            let mut classes: Vec<String> = Vec::new();
            let mut kind = MisplacedWriteKind::AlreadySet;
            let reported = arms.iter().all(|cn| {
                let Some(res) = self.resolve_field_in_ancestors(cn, member, module_index) else {
                    return false;
                };
                // A member found on a same-leaf stranger is a guess, and a
                // guess is no finding.
                let flags = match &res {
                    MethodResolution::Local { sym_id, .. } => self.symbol(*sym_id).flags,
                    MethodResolution::CrossFile { widened: true, .. } => return false,
                    MethodResolution::CrossFile { flags, .. } => *flags,
                };
                let scope = flags.set_scope();
                let write_once = flags.contains(SymbolFlags::READONLY);
                if scope == AccessScope::Anywhere && (!write_once || ((in_constructor || lazy) && !set)) {
                    return false;
                }
                let declaring = res.class();
                let site = sites.entry(writer).or_insert_with(|| NamingSite::in_class(self, writer, module_index));
                let in_family = site.admits(AccessScope::Family, declaring);
                let verdict = match scope {
                    // A trait's member is its composer's own.
                    AccessScope::Class
                        if !site.admits(scope, declaring)
                            && !(in_family && self.hit_class_declared(declaring, SymbolFlags::TRAIT, &res, module_index)) =>
                    {
                        MisplacedWriteKind::OutsideClass
                    }
                    AccessScope::Family if !in_family => MisplacedWriteKind::OutsideFamily,
                    // Only a write-once member has a place it is set in good
                    // form; a write from outside the family to one any code
                    // may set is what its set scope declares.
                    _ if write_once && in_family && set => MisplacedWriteKind::AlreadySet,
                    _ if write_once && in_family && !in_constructor && !lazy => {
                        MisplacedWriteKind::OutsideConstructor
                    }
                    _ => return false,
                };
                kind = kind.max(verdict);
                if !classes.iter().any(|c| c == declaring) {
                    classes.push(declaring.to_string());
                }
                true
            });
            if reported {
                out.push(MisplacedWrite { span: site.name_span, member: member.to_string(), classes, kind });
            }
        }
        out
    }

    /// The type SPELLING a field's declared type edges to — the `TypeName(n)`
    /// target of the field's `Variable → Edge(TypeName(n))` witness (`op_type`
    /// declared `PERL_BITFIELD16` → `Some("PERL_BITFIELD16")`). This is the
    /// alias/macro name whose provenance chain hover walks for the concrete
    /// leaf; the flow type (`inferred_type_via_bag`) is the join abstraction the
    /// same edge resolves to. `None` when the field's declared type is a
    /// primitive/committed value rather than an alias edge. Reads the field's
    /// OWNING analysis (cross-file fields resolve, like `field_type_on_class`).
    pub fn member_type_spelling(
        &self,
        class: &str,
        field: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<String> {
        match self.resolve_method_in_ancestors(class, field, module_index)? {
            MethodResolution::Local { sym_id, .. } => {
                self.type_name_edge_of(sym_id)
            }
            MethodResolution::CrossFile { class, .. } => {
                let idx = module_index?;
                // `type_name_edge_of` reads the field's `Edge(TypeName(_))`
                // witness — plus the symbol scan; take the whole view of
                // whichever candidate file holds the field.
                idx.visible_def_candidates(&class).iter().find_map(|cached| {
                    let full = idx.whole_present(cached);
                    let sym = full.symbols.iter().find(|s| {
                        matches!(s.kind, SymKind::Variable | SymKind::Field)
                            && s.name == field
                            && s.package.as_deref() == Some(class.as_str())
                    })?;
                    full.type_name_edge_of(sym.id)
                })
            }
        }
    }

    /// Resolve a value token (an enumerator USE) to its enum. An enumerator
    /// carries its enum as its symbol `package` (the enum-container work):
    /// `OP_SCOPE` → `opcode`. Local first, then cross-file by name
    /// (`get_cached(value)` finds the header that declares it — `op_type ==
    /// OP_SCOPE` in op.c resolves through opnames.h). `None` when `value` is
    /// not a packaged file-scope symbol (a plain int / local), so a
    /// non-enum comparison drops out of the domain fold.
    pub(crate) fn resolve_enumerator_enum(
        &self,
        value: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<String> {
        // "" is the extraction sentinel for a non-identifier operand — it
        // can't name an enumerator, so skip the symbol sweep + cache probe.
        if value.is_empty() {
            return None;
        }
        let packaged = |a: &FileAnalysis| {
            a.symbols
                .iter()
                .find(|s| {
                    s.name == value
                        && matches!(s.kind, SymKind::Variable | SymKind::Field | SymKind::Enumerator)
                        && s.package.is_some()
                })
                .and_then(|s| s.package.clone())
        };
        if let Some(p) = packaged(self) {
            return Some(p);
        }
        let idx = module_index?;
        // Symbols-axis read only (name/kind/package scan) — first candidate
        // file that attributes the value to a package.
        idx.visible_def_candidates(value)
            .iter()
            .find_map(|cached| packaged(&idx.symbols_present(cached)))
    }

    /// The canonical, language-generic `Member{owner, name, Holds}` subject for a
    /// field access `(class, name)` — the SAME bag primitive a C struct
    /// member folds onto (`witnesses::WitnessAttachment::Field`). This is the
    /// ONE place a field's project-wide identity is minted; every Perl field
    /// flavor (Moo/Moose `has`, Corinna `field`, classic `$self->{k}` hash
    /// slots, DBIC/Mojo columns) and the C struct member all route here, so
    /// downstream (domain fold, cross-class analysis) is source-agnostic —
    /// the consumer asks the subject, never the flavor (rule #10).
    ///
    /// `owner` is the DECLARING class: the `resolve_method_in_ancestors` walk
    /// (the one hover/goto-def use) climbs to the class whose accessor backs
    /// the slot, so an inherited/role field accessed on any receiver converges
    /// on one subject (a child's `$self->{name}` and the parent's `has 'name'`
    /// are the same `Holds` member). A classic hash slot with no accessor doesn't
    /// resolve through method lookup — it isn't inherited that way — so the
    /// owner falls back to the access class (its own per-class storage).
    pub fn field_subject(
        &self,
        class: &str,
        name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> crate::model::witnesses::WitnessAttachment {
        let owner = match self.resolve_method_in_ancestors(class, name, module_index) {
            Some(MethodResolution::Local { class, .. })
            | Some(MethodResolution::CrossFile { class, .. }) => class,
            None => class.to_string(),
        };
        crate::model::witnesses::WitnessAttachment::holds_of(owner, self.member_spaces().values, name.to_string())
    }

    /// Route a field ACCESS ref — in any of Perl's varied forms — onto its
    /// shared `Member{owner, name, Holds}` subject. The dispatch is on the access
    /// SHAPE (accessor call / hash-slot deref / Corinna field variable) to
    /// recover the owning class + slot name; identity minting is delegated to
    /// `field_subject`, so the field's FLAVOR never enters here. This is the
    /// projection every source-agnostic field consumer calls to fold a use
    /// onto the one subject (the Perl analog of the C domain-site routing).
    /// Parked: Perl domain typing isn't surfaced yet (go-live map "Deferred");
    /// the tests keep the routing proven until it is.
    #[allow(dead_code)]
    pub fn field_subject_of_ref(
        &self,
        r: &Ref,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<crate::model::witnesses::WitnessAttachment> {
        let (class, name) = match &r.kind {
            RefKind::MethodCall { .. } | RefKind::FieldAccess { .. } => {
                // A subject is one owner's slot; a union receiver reads several.
                let class = self.receiver_classes(r, module_index, ReceiverPolicy::Navigate).single()?.to_string();
                (class, r.unqualified_target_name(self.names()).to_string())
            }
            RefKind::HashKeyAccess { .. } => {
                // A subject is one owner's slot; a held value reads several.
                let owners = self.key_owner(r, module_index);
                let class = match owners.single()? {
                    HashKeyOwner::Class(c) | HashKeyOwner::Bridged { class: c } => c.clone(),
                    o @ HashKeyOwner::Input { .. } => o.constructor_class()?.to_string(),
                    _ => return None,
                };
                (class, r.target_name.clone())
            }
            RefKind::Variable => {
                // Corinna `field $x` use: the ref resolves to a Field symbol
                // whose package IS the declaring class (fields are per-class).
                let sym = self.symbol(r.resolved_symbol()?);
                if !matches!(sym.kind, SymKind::Field) {
                    return None;
                }
                let bare = sym.name.trim_start_matches(['$', '@', '%']);
                (sym.package.clone()?, bare.to_string())
            }
            _ => return None,
        };
        Some(self.field_subject(&class, &name, module_index))
    }

    /// The DOMAIN of a data field on `class` — the enum it is *used as*,
    /// recovered from usage (`slot == OP_CONST`, `slot = OP_FREED`, …).
    /// Keyed by the canonical `field_subject` (declaring-class owner), so
    /// every access — whatever the receiver's concrete struct — folds onto
    /// ONE subject.
    pub fn field_domain(
        &self,
        class: &str,
        field: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<NominalDomain> {
        let crate::model::witnesses::WitnessAttachment::Member { owner, aspect: crate::model::witnesses::MemberAspect::Holds, .. } =
            self.field_subject(class, field, module_index)
        else {
            return None;
        };
        self.field_domain_for_owner(&owner, field, module_index)
    }

    /// Fold this file's domain sites for `Member{owner, field, Holds}` and query
    /// `DomainCoherenceFold`. The witnesses are built into a scratch bag at
    /// query time because a site's enum resolves cross-file (the module
    /// index is only in hand here); the fold + majority rule live in the
    /// reducer (`witnesses::domain_coherence`).
    ///
    /// Two gates keep the vote honest:
    /// - **owner**: a site votes only when its own receiver resolves to the
    ///   SAME declaring owner as the queried subject (`domain_site_owner`) —
    ///   name-keyed pooling let `struct basket { int kind; }` contaminate
    ///   `struct crate { int kind; }`. A site whose receiver doesn't resolve
    ///   votes nowhere (we don't know whose slot it is).
    /// - **counter-evidence**: a gathered site whose value operand is not an
    ///   enumerator pushes `enum_type: None`, so the denominator is the
    ///   slot's whole interaction story, not the enum-shaped subset.
    pub fn field_domain_for_owner(
        &self,
        owner: &str,
        field: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<NominalDomain> {
        use crate::model::witnesses::{
            domain_coherence, ReducedValue, ReducerQuery, ReducerRegistry, Witness,
            WitnessAttachment, WitnessBag, WitnessPayload, WitnessSource,
        };
        let att = WitnessAttachment::holds_of(owner.to_string(), self.member_spaces().values, field.to_string());
        let mut bag = WitnessBag::new();
        for site in &self.pack.domain_sites {
            if site.slot != field {
                continue;
            }
            if self.domain_site_owner(site, module_index).as_deref() != Some(owner) {
                continue;
            }
            let enum_name = self.resolve_enumerator_enum(&site.value, module_index);
            bag.push(Witness {
                attachment: att.clone(),
                source: WitnessSource::Builder("field_domain".into()),
                payload: WitnessPayload::DomainCompare { enum_type: enum_name },
                span: site.slot_span,
            });
        }
        let reg = ReducerRegistry::with_defaults();
        // No context: the vote is these sites and nothing else. With one, a
        // slot whose vote fails falls through to the registry's cross-file
        // `Holds` ladder and answers the slot's declared VALUE as its domain.
        let q = ReducerQuery::new(&att, crate::model::witnesses::FrameworkFact::Plain, None);
        let domain = match reg.query(&bag, &q) {
            ReducedValue::Type(InferredType::ClassName(d)) => d,
            ReducedValue::Type(_)
            | ReducedValue::FactMap(_) | ReducedValue::Effects(_)
            | ReducedValue::None => return None,
        };
        // Confidence = dominant share, recomputed from the same witnesses the
        // reducer folded (the coherence helper reports it deterministically).
        let ws: Vec<&Witness> = bag.all().iter().collect();
        let confidence = domain_coherence(&ws)
            .map(|(_, count, total)| count as f32 / total as f32)
            .unwrap_or(0.0);
        Some(NominalDomain { domain, confidence })
    }

    /// The canonical `Holds` member owner of one domain site: the member ref at the
    /// site's own span (the member pattern captures the same field token the
    /// domain pattern does), its receiver's class, then the SAME
    /// `field_subject` ancestor walk that minted the queried subject — so an
    /// access through a subtype converges on the declaring owner (perl5's
    /// BASEOP-role structs all collapse to one `op_type` subject). `None`
    /// when the receiver doesn't resolve — such a site belongs to no subject.
    fn domain_site_owner(
        &self,
        site: &DomainSite,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<String> {
        let r = self
            .refs
            .iter()
            .find(|r| r.span == site.slot_span && r.member_site().is_some())?;
        // A site votes for one subject; a union receiver names several.
        let classes = self.receiver_classes(r, module_index, ReceiverPolicy::Navigate);
        let class = classes.single()?;
        let crate::model::witnesses::WitnessAttachment::Member { owner, aspect: crate::model::witnesses::MemberAspect::Holds, .. } =
            self.field_subject(class, &site.slot, module_index)
        else {
            return None;
        };
        Some(owner)
    }

    /// Reverse bridge: the slot spans in THIS file whose domain value
    /// resolves to `enum_name` — what a find-references on `enum_name` (or
    /// one of its enumerators) surfaces backward. A targeted scan of the
    /// stored domain sites, not a full witness sweep.
    pub fn field_sites_for_enum(
        &self,
        enum_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<Span> {
        self.pack.domain_sites
            .iter()
            .filter(|s| {
                self.resolve_enumerator_enum(&s.value, module_index).as_deref() == Some(enum_name)
            })
            .map(|s| s.slot_span)
            .collect()
    }

    /// The enumerators of `enum_name`, in declaration order — the members
    /// a `field == |` domain slot ranks first. An enumerator carries its
    /// enum as its symbol `package` (the inverse of `resolve_enumerator_enum`).
    /// Local first; when the enum is declared cross-file (perl5's `opcode`
    /// lives in a header, not the querying `.c`) its declaring file is
    /// fetched by name so members enumerate even when none are in scope.
    pub fn enum_members(
        &self,
        enum_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<String> {
        let collect = |a: &FileAnalysis| -> Vec<String> {
            a.symbols
                .iter()
                .filter(|s| {
                    matches!(s.kind, SymKind::Enumerator) && s.package.as_deref() == Some(enum_name)
                })
                .map(|s| s.name.clone())
                .collect()
        };
        let local = collect(self);
        if !local.is_empty() {
            return local;
        }
        module_index
            .and_then(|idx| {
                // First candidate file whose analysis yields members.
                idx.visible_def_candidates(enum_name)
                    .iter()
                    .map(|cached| collect(&idx.whole_present(cached)))
                    .find(|v| !v.is_empty())
            })
            .unwrap_or_default()
    }

    /// The `TypeName(n)` the declared bound of the variable or member `sym`
    /// edges to (the alias edge the skeleton emits for a class-shaped
    /// declared type).
    pub(crate) fn type_name_edge_of(&self, sym: SymbolId) -> Option<String> {
        use crate::model::witnesses::{BoundType, WitnessAttachment, WitnessPayload};
        let place = self.declared_place(sym);
        self.witnesses.bounds_of(&WitnessAttachment::Place(Box::new(place))).find_map(|w| match &w.payload {
            WitnessPayload::Bound { ty: BoundType::Edge(WitnessAttachment::TypeName(target)), .. } => Some(target.clone()),
            _ => None,
        })
    }

    /// Resolve a type-alias/macro spelling to its terminal concrete type by
    /// chasing the recorded `TypeName` alias graph (`U16 → U16TYPE → unsigned
    /// short`), cross-file capable. A thin `TypeName(name)` registry query —
    /// the same chase the field's flow type already performs, exposed so a
    /// display consumer can walk a chosen macro-variant body to its leaf
    /// without re-deriving the graph. `None` when the spelling doesn't resolve
    /// past itself (an unresolved `TypeName` is terminal → `ClassName(name)`,
    /// which this returns as-is for the caller to compare against the input).
    pub fn resolve_type_name(
        &self,
        name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<InferredType> {
        use crate::model::witnesses::{
            FrameworkFact, ReducedValue, ReducerQuery, ReducerRegistry, WitnessAttachment,
        };
        let att = WitnessAttachment::TypeName(name.to_string());
        let ctx = self.bag_context(module_index);
        let q = ReducerQuery::new(&att, FrameworkFact::Plain, Some(&ctx));
        let reg = ReducerRegistry::with_defaults();
        match reg.query(&self.witnesses, &q) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::FactMap(_) | ReducedValue::Effects(_) | ReducedValue::None => None,
        }
    }

    /// The class the code at `point` belongs to: the namespace in force
    /// where the language makes a namespace its class
    /// (`EnclosingClass::NamespaceInForce`, Perl), else the innermost scope
    /// a class body names.
    pub fn package_at(&self, point: Point) -> Option<&str> {
        // A Perl file that declares no package has an empty lane; its
        // scopes carry the implicit `main`.
        if self.names().enclosing_class == EnclosingClass::NamespaceInForce && !self.namespace_ranges.is_empty() {
            return self.namespace_at(point);
        }
        let scope = self.scope_at(point)?;
        let chain = self.scope_chain(scope);
        for scope_id in &chain {
            let s = &self.scopes[scope_id.0 as usize];
            if let Some(ref pkg) = s.package {
                return Some(pkg.as_str());
            }
        }
        None
    }

    /// The namespace in force at `point`, for every language (`None` =
    /// outside every section: the global namespace, or Perl before its
    /// first `package`).
    pub fn namespace_at(&self, point: Point) -> Option<&str> {
        namespace_range_at(&self.namespace_ranges, point).map(|r| r.namespace.as_str())
    }

    /// Whether `point` lies in text the parser could not read.
    pub fn unreadable_at(&self, point: Point) -> bool {
        self.unreadable.iter().any(|s| s.start <= point && point < s.end)
    }

    /// The import scope in force at `point`: the namespace lane's package,
    /// or the language's root package outside any. The same package the walk
    /// minted on each `Import`, so a binding read here sees exactly the
    /// `use`s that bind at `point`.
    pub fn import_scope_at(&self, point: Point) -> ImportScope<'_> {
        let package = self
            .namespace_at(point)
            .or(self.names().root_package.as_deref())
            .unwrap_or_default();
        ImportScope::in_package(package)
    }

    /// Trigger-matching view for plugin query hooks at `point`: the
    /// modules `use`d inside the enclosing package plus the transitive
    /// parent chain. Mirrors what the builder assembles at emit time so
    /// query hooks can be gated by the same `PluginRegistry::applicable`
    /// filter instead of running against every bundled plugin.
    pub fn trigger_view_at(&self, point: Point) -> (Vec<String>, Vec<String>) {
        let pkg = match self.package_at(point) {
            Some(p) => p.to_string(),
            None => return (Vec::new(), Vec::new()),
        };
        let uses = self.package_uses(&pkg).to_vec();
        // Local-only transitive parents: no index (emit-time never had
        // cross-file resolution) and the app-surface edge masked off —
        // a consumer is not a descendant of the synthetic surface for
        // trigger gating.
        let mut parents = Vec::new();
        let graph = crate::model::graph::GraphView::new(self, None);
        graph.walk(
            crate::model::graph::Node::Class(pkg),
            crate::model::graph::EdgeKindMask::INHERITS,
            &mut |n| {
                if let crate::model::graph::Node::Class(c) = n {
                    parents.push(c.clone());
                }
                crate::model::graph::WalkControl::Continue
            },
        );
        (uses, parents)
    }

    /// The namespace a class identity carries, for a use-map language: the
    /// qualifier of the FQN, the global namespace spelled `""`. `None`
    /// for a language whose spellings are identities as written, so a
    /// consumer's origin-side ladder (pins, own namespace) still answers
    /// there.
    pub fn identity_namespace(&self, cls: &str) -> Option<String> {
        self.pack.names.use_map_sep()?;
        Some(split_qualified(cls, self.names()).0.unwrap_or_default().to_string())
    }

    /// The identity a class spelling written in this file names: the
    /// use-map's answer for a namespace-separated pack, the spelling
    /// itself otherwise (Perl's `Foo::Bar` is already its identity).
    ///
    /// Takes a WRITTEN spelling — a ref's `target_name`, an invocant
    /// bareword — never an identity. Resolution is not idempotent: a
    /// relative qualified spelling resolves its head through the file's
    /// imports, so feeding it an FQN whose head collides with an import
    /// alias re-qualifies it (`use_map_tests::resolve_is_not_idempotent`).
    /// Symbols, parents and witnesses already carry identities (the
    /// extractor resolves as it mints); only ref text is written.
    ///
    /// `site` is where the spelling is written: only the rows that reach
    /// it, and the namespace in force there, take part.
    pub fn class_spelling_identity(&self, written: &str, site: Point) -> String {
        match self.use_map_at(site) {
            Some(map) => map.resolve(written).identity(map.sep),
            None => written.to_string(),
        }
    }

    /// The identity the class token of `r` names, as THIS file spells it:
    /// a token inside one of the file's own import rows names the row's
    /// class in full (`use A\B\Parser as X;` — `Parser` there is `A\B\Parser`,
    /// never this file's own `Parser`); anywhere else the written spelling
    /// resolves through the use-map. The one spelling→identity ladder the
    /// PackageRef lanes (goto-def, hover, references) share.
    pub fn spelled_identity(&self, r: &Ref) -> String {
        match (self.pack.names.use_map_sep(), self.pack.use_row_covering(&r.span)) {
            (Some(sep), Some(row)) => row.name.identity(sep),
            // the ref's own scope, not the innermost one around its site:
            // extraction minted where the spelling is looked up
            _ => match self.use_map_in(r.span.start, r.scope) {
                Some(map) => map.resolve(&r.target_name).identity(map.sep),
                None => r.target_name.clone(),
            },
        }
    }

    /// The names a free-name reference `r` — a call, an imported function,
    /// a constant read — may denote, in the order its language looks them
    /// up in `r`'s table (`Ref::free_name_table`): the free-name half of
    /// `spelled_identity`, through the same use-map. A token inside one of
    /// the file's own rows of that table names the row's name; a qualified
    /// spelling names one, its qualifier resolved like a class spelling's;
    /// a bare one a row of the table binds names that row's; any other bare
    /// one is the language's `FreeNameLookup` (PHP's namespace first, then
    /// the global name). A language without a use-map names the leaf.
    pub fn free_names(&self, r: &Ref) -> Vec<QualifiedName> {
        let table = r.free_name_table().unwrap_or(NameTable::Function);
        let bare = || vec![QualifiedName::new("", r.unqualified_target_name(self.names()))];
        if self.pack.names.use_map_sep().is_none() {
            return bare();
        }
        if let Some(row) = self.pack.use_row_covering(&r.span).filter(|row| row.table == table) {
            return vec![row.name.clone()];
        }
        match self.use_map_in(r.span.start, r.scope) {
            Some(map) => map.free_name_ladder(table, &r.target_name, crate::model::conventions::conventions_of(&self.language).free_names),
            None => bare(),
        }
    }

    /// `free_names`, each as the identity it is filed under
    /// (`linkage_identity`).
    pub fn free_name_identities(&self, r: &Ref) -> Vec<String> {
        let sep = self.pack.names.use_map_sep().unwrap_or_default();
        self.free_names(r).iter().map(|q| q.identity(sep)).collect()
    }

    /// This file's own declaration of `table` filed under `identity` — the
    /// free-name half of `find_type_decl` (`NameTable::holds`,
    /// `linkage_identity`).
    pub fn declared_free_name(&self, table: NameTable, identity: &str) -> Option<&Symbol> {
        let leaf = name_match_key(identity, self.names());
        self.symbols()
            .iter()
            .filter(|s| s.name == leaf)
            .find(|s| table.holds(s) && self.linkage_identity(s) == identity)
    }

    /// This file's own declaration the free-name reference `r` names: the
    /// first of its `free_names` declared here, the one its extraction
    /// pinned.
    pub fn free_name_symbol(&self, r: &Ref) -> Option<&Symbol> {
        let table = r.free_name_table()?;
        let sep = self.pack.names.use_map_sep().unwrap_or_default();
        self.free_names(r).iter().find_map(|q| self.declared_free_name(table, &q.identity(sep)))
    }

    /// The name the free-name reference `r` resolves to: the first of its
    /// `free_names` this file declares — the one its extraction pinned —
    /// else the first anything `index` holds declares. `None` when nothing
    /// declares any (a runtime's own constant, an unindexed function); it
    /// never widens.
    pub fn free_name_declared(&self, r: &Ref, index: Option<&dyn CrossFileLookup>) -> Option<QualifiedName> {
        let table = r.free_name_table()?;
        if let Some(sym) = self.free_name_symbol(r) {
            return Some(QualifiedName::new(sym.package.as_deref().unwrap_or_default(), &sym.name));
        }
        let sep = self.pack.names.use_map_sep().unwrap_or_default();
        let names = self.free_names(r);
        let index = index?;
        names.into_iter().find(|q| {
            let identity = q.identity(sep);
            index
                .visible_def_candidates(&identity)
                .iter()
                .any(|c| index.symbols_present(c).declared_free_name(table, &identity).is_some())
        })
    }

    /// The class a call-shaped token names, for a use-map language where
    /// calling a class constructs it (python's `from m import User`,
    /// `User()`; `NameSpellings::class_call`): the token's spelled
    /// identity, when a class is declared under it here or in a file the
    /// index holds. `None` leaves the token a call — always, in a language
    /// that constructs with syntax of its own (PHP's `new`).
    pub fn class_named_by_call(&self, r: &Ref, index: Option<&dyn CrossFileLookup>) -> Option<String> {
        self.pack.names.class_call_sep()?;
        let identity = self.spelled_identity(r);
        let declared = self.find_type_decl(&identity).is_some()
            || index.is_some_and(|ix| {
                ix.def_candidates(&identity).iter().any(|c| ix.symbols_present(c).find_type_decl(&identity).is_some())
            });
        declared.then_some(identity)
    }

    /// This file's own Package/Class declaration filed under `identity` —
    /// an exact lookup, never a leaf match: for a namespaced pack the
    /// symbol carries the FQN, for Perl the package name IS the identity.
    pub fn find_type_decl(&self, identity: &str) -> Option<Span> {
        self.symbols_named(identity)
            .iter()
            .map(|&sid| self.symbol(sid))
            .find(|s| matches!(s.kind, SymKind::Package | SymKind::Class) && s.name == identity)
            .map(|s| s.selection_span)
    }

    /// This file's own class declaration whose leaf is `leaf`, under any
    /// namespace: what a widened candidate stands in with.
    pub fn declared_class_with_leaf(&self, leaf: &str) -> Option<&Symbol> {
        self.symbols()
            .iter()
            .find(|s| matches!(s.kind, SymKind::Class) && name_match_key(&s.name, self.names()) == leaf)
    }

    /// The class, function and constant references in this file whose
    /// identity nothing indexed declares, answered instead by a same-leaf
    /// one of another namespace — the widened answers the
    /// `resolved-by-widening` lane says out loud. `index` is this file's own
    /// scoped view; a scope that never widens (every language but a use-map
    /// one) yields nothing. A name this file declares itself is never
    /// widened, indexed or not.
    pub fn widened_references(&self, index: &dyn CrossFileLookup) -> Vec<WidenedRef> {
        if self.names().use_map_sep().is_none() {
            return Vec::new();
        }
        let mut verdicts: std::collections::HashMap<(NameTable, Vec<String>), Option<(String, String)>> =
            std::collections::HashMap::new();
        let mut out = Vec::new();
        for r in self.refs().iter() {
            let key = match (r.kind == RefKind::PackageRef, r.free_name_table()) {
                (true, _) => (NameTable::Class, vec![self.spelled_identity(r)]),
                (false, Some(table)) => (table, self.free_name_identities(r)),
                (false, None) => continue,
            };
            let verdict = verdicts.entry(key).or_insert_with_key(|(table, named)| {
                let first = named.first()?.clone();
                if *table == NameTable::Class {
                    if self.find_type_decl(&first).is_some() {
                        return None;
                    }
                    return widened_class_stand_ins(index, &first, self.names()).into_iter().next().map(|w| (first, w.class));
                }
                if named.iter().any(|id| self.declared_free_name(*table, id).is_some()) {
                    return None;
                }
                let (decls, widened) = callee_declarations(index, *table, named, self.names());
                widened.then(|| decls.into_iter().next().map(|d| (first, d.identity))).flatten()
            });
            if let Some((named, resolved)) = verdict {
                out.push(WidenedRef { span: r.span, named: named.clone(), resolved: resolved.clone() });
            }
        }
        out
    }

    /// The namespace this file's own `class LEAF` declaration carries
    /// (`None` package = the global namespace, spelled `""`). `None` when
    /// the file declares no such class.
    pub fn declared_class_namespace(&self, leaf: &str) -> Option<String> {
        self.symbols()
            .iter()
            .find(|s| matches!(s.kind, SymKind::Class) && (s.name == leaf || name_match_key(&s.name, self.names()) == leaf))
            .map(|s| s.package.clone().unwrap_or_default())
    }

    /// The namespace `leaf` means AS SEEN FROM this file — the use-map
    /// pins' answer (`UseMapPins::namespace_of`: the file's own declaration,
    /// its `use` rows with aliases honored, its qualified spellings, and its
    /// own namespace for a leaf it spells bare). `None` = the file makes no
    /// claim, and every consumer of the pin stands down.
    pub fn leaf_namespace(&self, leaf: &str) -> Option<String> {
        self.use_map_pins().namespace_of(leaf).map(str::to_string)
    }

    /// Every leaf→namespace pin this file carries — its own class
    /// declarations plus its qualified imports — the table a use-map
    /// visibility axis is built from (`UseMapPins`). A leaf with
    /// CONFLICTING evidence (declared here AND imported bare from
    /// elsewhere, or imported bare from two namespaces) pins to nothing —
    /// a wrong pin is a silent wrong answer. An ALIASED import never
    /// conflicts: it pins the alias spelling and adds its namespace to
    /// `visible` for the real leaf (`use Support\Collection as
    /// BaseCollection; class Collection extends BaseCollection` pins
    /// `Collection` to this file's own class and keeps `Support` reachable
    /// for the parent walk).
    /// `spelled` is every leaf the file writes as a class token (type
    /// positions, parent clauses, `new X`, `X::m()` receivers): the
    /// own-namespace default applies to those alone, never to a leaf the
    /// file only reaches through some other class's dispatch.
    pub fn use_map_pins(&self) -> std::sync::Arc<UseMapPins> {
        self.use_map_pins
            .get_or_init(|| std::sync::Arc::new(self.leaf_namespace_pins()))
            .clone()
    }

    /// This file's use-map as seen from `site`: the rows that reach it and
    /// the namespace in force there. `None` for a language whose spellings
    /// are identities as written (`ClassSpelling::Identity`): there is no
    /// map to resolve through.
    pub fn use_map_at(&self, site: Point) -> Option<UseMap<'_>> {
        UseMap::at(&self.pack.use_rows, &self.namespace_ranges, &self.scopes, &self.pack.names, site, self)
    }

    /// The names this file's module gives what it imports, each with the
    /// identity it names (`click.Group` → `click.core.Group`): what another
    /// file reaches through this module. A row naming the module itself
    /// (`from . import core` in `pkg`) binds nothing new.
    pub fn module_members(&self) -> impl Iterator<Item = (String, String)> + '_ {
        let sep = self.pack.names.use_map_sep();
        self.pack.use_rows.iter().filter_map(move |row| {
            let sep = sep?;
            let (member, target) = (row.member.as_ref()?.identity(sep), row.name.identity(sep));
            (member != target).then_some((member, target))
        })
    }

    /// `use_map_at` for a spelling whose scope is in hand — a ref's, which
    /// extraction minted (a header's code, a base class's, is the header
    /// scope's, outside the def's own).
    fn use_map_in(&self, site: Point, scope: ScopeId) -> Option<UseMap<'_>> {
        UseMap::in_scope(&self.pack.use_rows, &self.namespace_ranges, &self.scopes, &self.pack.names, site, scope, self)
    }

    fn leaf_namespace_pins(&self) -> UseMapPins {
        let mut pins: std::collections::HashMap<String, Option<String>> =
            std::collections::HashMap::new();
        let pin = |pins: &mut std::collections::HashMap<String, Option<String>>,
                       leaf: &str,
                       ns: &str| {
            pins.entry(leaf.to_string())
                .and_modify(|p| {
                    if p.as_deref() != Some(ns) {
                        *p = None;
                    }
                })
                .or_insert_with(|| Some(ns.to_string()));
        };
        let mut visible: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for row in self.pack.use_rows.iter().filter(|r| r.table == NameTable::Class) {
            let QualifiedName { namespace: ns, leaf } = &row.name;
            match &row.alias {
                // An aliased row pins the alias spelling, never the real
                // leaf (`use Script\Event as ScriptEvent` in a file whose
                // bare `Event` is its own namespace's class), and keeps the
                // real leaf's namespace reachable.
                Some(alias) => {
                    pin(&mut pins, alias, ns);
                    let v = visible.entry(leaf.clone()).or_default();
                    if !v.contains(ns) {
                        v.push(ns.clone());
                    }
                }
                // A bare row (`use Exception;`) names the GLOBAL namespace: the
                // empty pin keeps a same-leaf class of the file's own namespace
                // from claiming the name.
                None => pin(&mut pins, leaf, ns),
            }
        }
        for s in self.symbols().iter() {
            if s.kind == SymKind::Class {
                // the symbol is filed under its identity (the FQN for a
                // namespaced pack); the pin is keyed by the leaf it binds
                let ns = s.package.clone().unwrap_or_default();
                pin(&mut pins, &name_match_key(&s.name, self.names()), &ns);
            }
        }
        // The pins answer for the whole origin, so its own namespace is
        // one only when every section names the same; a file of several
        // makes no own-namespace claim (its sites resolve their own).
        let mut sections = self.namespace_ranges.iter().map(|s| s.namespace.as_str());
        let own_ns = sections
            .next()
            .filter(|first| sections.all(|s| s == *first))
            .map(str::to_string);
        // A qualified spelling names its namespace outright — the use-map
        // resolver's answer for the qualifier it was written under. The
        // spellings carry no site, so they read the whole-file view.
        if let Some(sep) = self.pack.names.use_map_sep() {
            let map = UseMap { rows: &self.pack.use_rows, scope_step: None, own_namespace: own_ns.as_deref(), sep, site: None };
            for (leaf, prefix) in &self.pack.qualified_spellings {
                pin(&mut pins, leaf, &map.resolve_in(prefix, leaf).namespace);
            }
        }
        let mut spelled: std::collections::HashSet<String> = std::collections::HashSet::new();
        for r in self.refs() {
            // an import row's own leaf is not the file spelling the name
            if self.pack.in_import_row(&r.span) {
                continue;
            }
            match &r.kind {
                RefKind::PackageRef | RefKind::FunctionCall | RefKind::ImportedName | RefKind::Bareword => {
                    spelled.insert(r.unqualified_target_name(self.names()).to_string());
                }
                RefKind::MethodCall { invocant, .. } | RefKind::FieldAccess { invocant, .. } => {
                    let t = invocant.text();
                    if crate::model::conventions::is_bareword_class_name(t, self.names()) {
                        spelled.insert(name_match_key(t, self.names()));
                    }
                }
                _ => {}
            }
        }
        for (leaf, ns) in &pins {
            if let Some(ns) = ns {
                let v = visible.entry(leaf.clone()).or_default();
                if !v.contains(ns) {
                    v.insert(0, ns.clone());
                }
            }
        }
        UseMapPins { pins, own_namespace: own_ns, spelled, visible, names: self.pack.names.clone() }
    }
}

impl ScopeClasses for FileAnalysis {
    fn declares_in(&self, scope: ScopeId, identity: &str) -> bool {
        self.symbols.declared_directly_in(scope).iter().any(|sid| {
            let s = &self.symbols[sid.0 as usize];
            matches!(s.kind, SymKind::Package | SymKind::Class) && s.name == identity
        })
    }
}

/// The candidates every list offers, by label (the first list's candidate
/// kept): what holds whichever arm a value takes.
pub fn shared_candidates(lists: impl IntoIterator<Item = Vec<CompletionCandidate>>) -> Vec<CompletionCandidate> {
    let mut lists = lists.into_iter();
    let Some(mut out) = lists.next() else { return Vec::new() };
    for other in lists {
        let labels: HashSet<String> = other.into_iter().map(|c| c.label).collect();
        out.retain(|c| labels.contains(&c.label));
    }
    out
}
