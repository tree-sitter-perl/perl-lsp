//! Class/member query methods: method return types, member completion
//! surfaces, field/enum domains, package context.

use super::*;
use crate::model::witnesses::ArgCount;
use std::collections::HashMap;

impl FileAnalysis {
    /// What this file states `Symbol(sym_id)` returns at this arity, no
    /// other file consulted. Tests only: a reader asks
    /// `symbol_return_type_via_bag_ctx` with its index, since a chain
    /// through another file answers only there.
    #[cfg(test)]
    pub(crate) fn symbol_return_type_stated(
        &self,
        sym_id: SymbolId,
        arg_count: Option<usize>,
    ) -> Option<InferredType> {
        self.symbol_return_type_via_bag_ctx(sym_id, arg_count, None)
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
            .map(object_of);
        self.symbol_return_type_with_receiver(sym_id, arg_count, module_index, receiver)
    }

    /// `symbol_return_type_via_bag_ctx` called on `receiver`.
    pub(crate) fn symbol_return_type_with_receiver(
        &self,
        sym_id: SymbolId,
        arg_count: Option<usize>,
        module_index: Option<&dyn CrossFileLookup>,
        receiver: Option<InferredType>,
    ) -> Option<InferredType> {
        use crate::model::witnesses::{
            Called, PassedArgs, ReducedValue, ReducerQuery, ReducerRegistry,
            WitnessAttachment,
        };
        // What this one body gives, whatever the class wraps it in.
        let sub = Called::unwrapped(WitnessAttachment::Symbol(sym_id));
        let reg = ReducerRegistry::with_defaults();
        let ctx = self.bag_context(module_index);
        let q = ReducerQuery::of_call(&sub, Some(&ctx), PassedArgs::default(), ArgCount::stated(arg_count)).with_receiver(receiver);
        match reg.query(&self.witnesses, &q) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::Effects(_) | ReducedValue::None => None,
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
        // Receiver evaluates to ClassName(Bar). Same
        // policy as `query_sub_return_type`'s class-fallback rule.
        self.method_return_type_on(&DispatchTarget::named(class_name), method_name, module_index, ArgCount::stated(arg_count))
    }

    /// `find_method_return_type` with the receiver's FULL value threaded
    /// into the `Member` query — the receiver-relative shapes
    /// (`ReturnExpr::Receiver`, `Operator(ParamOf)`) substitute the
    /// value itself rather than a bare class projection. Callers with a
    /// value in hand pass a rung of its ladder (via `member_value_type`);
    /// the wrapper above asks by the class's name alone.
    pub(crate) fn method_return_type_on(
        &self,
        on: &DispatchTarget,
        method_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
        arg_count: ArgCount,
    ) -> Option<InferredType> {
        use crate::model::witnesses::{
            Called, PassedArgs, ReducedValue, ReducerQuery, ReducerRegistry,
            WitnessAttachment,
        };
        let ctx = self.bag_context(module_index);
        let method = Called::looked_up(&self.witnesses, Some(&ctx), WitnessAttachment::returns_of(on.class.clone(), method_name.to_string()));
        let q = ReducerQuery::of_call(&method, Some(&ctx), PassedArgs::default(), arg_count).with_receiver(Some(on.receiver.clone()));
        let reg = ReducerRegistry::with_defaults();
        match reg.query(&self.witnesses, &q) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::Effects(_) | ReducedValue::None => None,
        }
    }

    /// How a member list names the method `method_name` of `class_name`,
    /// declared by `defining_class` when that is another class.
    ///
    /// `opaque_return` lets the declaring plugin say "this chain link is
    /// internal plumbing", so neither the class nor the return type shows.
    /// The plugin declares it where the method LIVES, which during an
    /// ancestor walk is the defining class (Users inheriting the helper from
    /// Mojolicious::Controller), so both classes are asked.
    pub(super) fn method_row(
        &self,
        class_name: &str,
        method_name: &str,
        defining_class: Option<&str>,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> CandidateDetail {
        let from = defining_class.filter(|dc| *dc != class_name);
        let opaque = std::iter::once(class_name)
            .chain(from)
            .any(|c| self.method_opaque_return_cross_file(c, method_name, module_index));
        if opaque {
            return CandidateDetail::Text(String::new());
        }
        CandidateDetail::Method(MethodRow {
            class: class_name.to_string(),
            method: method_name.to_string(),
            from: from.map(str::to_string),
        })
    }

    /// The rows' texts, each with its method's return type where one is
    /// known. One pass types them all: the methods of a class call each
    /// other, so an answer one needed serves the rest.
    pub fn typed_rows(&self, rows: &[MethodRow], module_index: Option<&dyn CrossFileLookup>) -> Vec<String> {
        let _pass = self.sweep_pass(module_index);
        rows.iter()
            .map(|row| {
                let returns = self
                    .find_method_return_type(&row.class, &row.method, module_index, None)
                    .filter(|t| t.is_known());
                match returns {
                    Some(t) => format!("{} → {}", row.place(), self.render_type(&t)),
                    None => row.place(),
                }
            })
            .collect()
    }

    /// Does the Method/Sub `method_name` on `class_name` opt out of
    /// rendering its return type at call sites? Plugin-declared via
    /// `opaque_return` on the symbol's detail. Walks both local
    /// symbols and any cross-file modules that emit content on the
    /// class (plugin helpers land in the file where the registration
    /// runs, not in the target class's own module).
    fn method_opaque_return(&self, class_name: &str, method_name: &str) -> bool {
        self.symbols
            .callables_in(method_name, Some(class_name))
            .any(|sym| matches!(sym.detail, SymbolDetail::Sub { opaque_return: true, .. }))
    }

    /// Cross-file-aware variant: used by `method_row` during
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
    /// those every value it may be offers (the first one's candidate kept), so
    /// an accepted name dispatches whichever the value is. A value of several
    /// classes at once offers what any of them does.
    pub fn shared_members(
        &self,
        classes: &ReceiverClasses,
        members_of: impl Fn(&str) -> Vec<CompletionCandidate>,
    ) -> Vec<CompletionCandidate> {
        shared_candidates(classes.each_value().map(|of| {
            let mut seen: HashSet<String> = HashSet::new();
            let mut members = Vec::new();
            for class in of {
                members.extend(members_of(class).into_iter().filter(|c| !seen.contains(&c.label)));
                seen.extend(members.iter().map(|c: &CompletionCandidate| c.label.clone()));
            }
            members
        }))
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
        for sym in self.symbols.types_named(class_name) {
            if matches!(sym.kind, SymKind::Class) {
                candidates.push(CompletionCandidate {
                    label: "new".to_string(),
                    kind: SymKind::Method,
                    is_static: false,
                    detail: Some(self.method_row(class_name, "new", None, module_index)),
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
        self.collect_root_methods(class_name, module_index, &mut candidates, &mut seen_names);

        candidates
    }

    /// What the language gives every class, held back until the typed prefix
    /// names it (`MemberRank::waits_for_prefix`). A name no class has gets
    /// none: callers read an empty list as no receiver they know.
    fn collect_root_methods(
        &self,
        class_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
        candidates: &mut Vec<CompletionCandidate>,
        seen_names: &mut HashSet<String>,
    ) {
        let root = &crate::model::conventions::conventions_of(&self.language).root;
        if candidates.is_empty() && !super::ancestry::class_declared(class_name, self.symbols(), module_index) {
            return;
        }
        if let Some(class) = root.class {
            self.collect_class_methods(class_name, class, crate::model::graph::WalkBound::ISA.max_visits, module_index, candidates, seen_names, &NamingSite::outside(), None, false);
        }
        for member in root.members.iter().filter(|m| m.is_named()) {
            if !seen_names.insert(member.name.to_string()) {
                continue;
            }
            candidates.push(CompletionCandidate {
                label: member.name.to_string(),
                kind: SymKind::Method,
                is_static: false,
                detail: Some(root.class.map_or_else(|| class_name.to_string(), |from| format!("{class_name} (from {from})")).into()),
                insert_text: None,
                sort_priority: PRIORITY_LESS_RELEVANT,
                additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: Some(MemberRank::of_root()),
            });
        }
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
            .every()
            .find(|s| {
                matches!(s.kind, SymKind::Sub | SymKind::Method) && self.symbol_in_class(s.id, cls)
            })
            .map(|m| m.scope);
        // An instance's slots first, as member access reads them.
        for sym in self.symbols.every() {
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
        // A bodiless method DECLARATION (`void f(int arg1, int arg2);`) or a
        // function-pointer typedef (`using F = void(*)(void* arg1)`) carries no
        // `@scope.sub` body, so its parameters land directly on the class body
        // scope with the sticky class package — indistinguishable from a data
        // member by scope/kind alone (they're `Variable`, like inline-union
        // members we DO want). A parameter's selection span sits inside a
        // recorded parameter-list region; that's the value-borne discriminator
        // (same idiom the use-after-move param check uses).
        for sym in self.symbols.every() {
            if matches!(sym.kind, SymKind::Variable | SymKind::Field)
                && self.symbol_in_class(sym.id, cls)
                // A Field is class content BY KIND — extraction only mints it
                // for real data members, and constructor promotion (php
                // `__construct(public string $name)`) legitimately declares
                // one inside a parameter list, so the locals gates below
                // apply to Variables only.
                && (matches!(sym.kind, SymKind::Field)
                    || (self.pack.param_regions.holding(sym.selection_span).next().is_none()
                        // the class body itself, or a nested container body
                        // inside it (an inline union's members complete flat
                        // on the struct) — but never a method body (its
                        // locals carry the sticky class package too; the Sub
                        // boundary is what marks them locals).
                        && class_body.is_none_or(|cb| {
                            self.scope_chain(sym.scope).contains(&cb)
                                && !self.scope_within_sub_body(sym.scope)
                        })))
                && !self.is_receiver(sym)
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
        for sym in self.symbols.every() {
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
                    for cached in mi.visible_def_candidates(cls, Acquire::Land) {
                        let there = MemberPlace::in_file(module_index, &cached.path, depth);
                        mi.symbols_present(&cached).collect_class_fields(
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
        self.symbols.declared_directly_in(sc.parent?).find(|c| {
            c.id != sym.id && c.flags.contains(SymbolFlags::UNION) && contains(&c.span, &sc.span)
        })
    }

    /// The other members overlaying `sym`'s storage — Variables sharing its
    /// union body scope, rendered `name: type` (bare name when untyped).
    /// `None` when `sym` isn't a union member.
    pub fn union_overlay(&self, sym: &Symbol, idx: Option<&dyn CrossFileLookup>) -> Option<Vec<String>> {
        self.union_container_of(sym)?;
        Some(
            self.symbols
                .declared_directly_in(sym.scope)
                .filter(|s| s.id != sym.id && matches!(s.kind, SymKind::Variable | SymKind::Field))
                .map(|s| {
                    match self.variable_type_whole(&s.name, crate::model::witnesses::ReadPoint::position(s.span.end), idx) {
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
        let theirs;
        let (home, sym, index) = match self.resolve_member_in_ancestors(class, field, module_index, want)? {
            MethodResolution::Local { sym_id, .. } => (self, self.symbol(sym_id), module_index),
            MethodResolution::Root { .. } => return None,
            // The field's type lives in the OWNING file's bag.
            MethodResolution::CrossFile { at, .. } => {
                let at = at?;
                theirs = module_index?.whole_present(&at.module);
                (&*theirs, at.symbol(&theirs)?, None)
            }
        };
        // A stored member's value; a callable the ask reached has none.
        if MemberKind::of_symbol(sym).mode != MemberMode::Value {
            return None;
        }
        home.place_type_whole(&home.declared_place(sym.id), crate::model::witnesses::ReadPoint::position(sym.span.end), index)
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
        for r in self.refs().every() {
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
            // Only a write-once member turns on it, and few files have one.
            let state = std::cell::LazyCell::new(|| {
                let held = r.access_place().and_then(|place| self.place_top(place, r.read_point_at(site.name_span.start), module_index));
                let lazy = r.access == AccessKind::WriteIfUnset || held.as_ref().is_some_and(|t| t.is_undef());
                let set = !lazy && held.is_some_and(|t| t.is_known() && !t.may_be_undef());
                (lazy, set)
            });
            let (lazy, set) = (|| state.0, || state.1);
            let in_constructor = self.scope_chain(r.scope).iter().any(|&sc| {
                self.scope(sc)
                    .owner
                    .is_some_and(|sym| self.symbol(sym).flags.contains(SymbolFlags::CONSTRUCTOR))
            });
            let member = r.unqualified_target_name(self.names());
            let mut classes: Vec<String> = Vec::new();
            let mut kind = MisplacedWriteKind::AlreadySet;
            let mut misplaced = |cn: &str| {
                let Some(res) = self.resolve_field_in_ancestors(cn, member, module_index) else {
                    return false;
                };
                // A member found on a same-leaf stranger is a guess, and a
                // guess is no finding.
                let flags = match &res {
                    MethodResolution::Local { sym_id, .. } => self.symbol(*sym_id).flags,
                    MethodResolution::CrossFile { widened: true, .. } | MethodResolution::Root { .. } => return false,
                    MethodResolution::CrossFile { flags, .. } => *flags,
                };
                let scope = flags.set_scope();
                let write_once = flags.contains(SymbolFlags::READONLY);
                if scope == AccessScope::Anywhere && (!write_once || ((in_constructor || lazy()) && !set())) {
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
                    _ if write_once && in_family && set() => MisplacedWriteKind::AlreadySet,
                    _ if write_once && in_family && !in_constructor && !lazy() => {
                        MisplacedWriteKind::OutsideConstructor
                    }
                    _ => return false,
                };
                kind = kind.max(verdict);
                if !classes.iter().any(|c| c == declaring) {
                    classes.push(declaring.to_string());
                }
                true
            };
            // Every value the receiver may be, on whichever of its classes has
            // the member.
            let reported = arms.each_value().all(|of| of.iter().any(|cn| misplaced(cn)));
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
        want: MemberKind,
    ) -> Option<String> {
        match self.resolve_member_in_ancestors(class, field, module_index, want)? {
            MethodResolution::Local { sym_id, .. } => self.type_name_edge_of(sym_id),
            MethodResolution::Root { .. } => None,
            MethodResolution::CrossFile { at, .. } => {
                let at = at.filter(|at| !at.is_callable())?;
                let full = module_index?.whole_present(&at.module);
                full.type_name_edge_of(at.symbol(&full)?.id)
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
                .named(value)
                .find(|s| {
                    matches!(s.kind, SymKind::Variable | SymKind::Field | SymKind::Enumerator)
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
        idx.visible_def_candidates(value, Acquire::Land)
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
            Some(MethodResolution::Root { .. }) | None => class.to_string(),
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
    #[cfg(test)]
    pub fn field_subject_of_ref(
        &self,
        r: &Ref,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<crate::model::witnesses::WitnessAttachment> {
        let (class, name) = match &r.kind {
            RefKind::MethodCall { .. } | RefKind::FieldAccess { .. } => {
                // A subject is one owner's slot; a union receiver reads several.
                let class = self.receiver_classes(r, module_index, ReceiverPolicy::Navigate).hoped()?.to_string();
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
        let q = ReducerQuery::new(&att, None);
        let domain = match reg.query(&bag, &q) {
            ReducedValue::Type(t) => t.class_name()?.to_string(),
            ReducedValue::Effects(_) | ReducedValue::None => return None,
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
            .starting_at(site.slot_span.start)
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
                .every()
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
                idx.visible_def_candidates(enum_name, Acquire::Land)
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
            ReducedValue, ReducerQuery, ReducerRegistry, WitnessAttachment,
        };
        let att = WitnessAttachment::TypeName(name.to_string());
        let ctx = self.bag_context(module_index);
        let q = ReducerQuery::new(&att, Some(&ctx));
        let reg = ReducerRegistry::with_defaults();
        match reg.query(&self.witnesses, &q) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::Effects(_) | ReducedValue::None => None,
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
        self.namespace_ranges.at(point).map(|r| r.namespace.as_str())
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

    /// The subs of this file a bare call of `name` at `at` may run: those of
    /// the package in force. A language with no root package links names flat,
    /// so there every sub of that name is one.
    pub(crate) fn bare_callables(&self, name: &str, at: Point) -> super::FoundSymbols<'_> {
        match self.names().root_package {
            Some(_) => self.symbols.qualified_callables(name, self.import_scope_at(at).package()),
            None => self.symbols.callables_named(name),
        }
    }

    /// Trigger-matching view for plugin query hooks at `point`: the
    /// modules `use`d inside the enclosing package plus the transitive
    /// parent chain. Mirrors what the builder assembles at emit time so
    /// query hooks can be gated by the same `PluginRegistry::applicable`
    /// filter instead of running against every bundled plugin.
    pub fn trigger_view_at(&self, point: Point) -> (Vec<String>, Vec<String>, Option<crate::model::witnesses::FrameworkFact>) {
        let pkg = match self.package_at(point) {
            Some(p) => p.to_string(),
            None => return (Vec::new(), Vec::new(), None),
        };
        let framework = self.package_framework(&pkg);
        let uses = self.package_uses(&pkg).to_vec();
        // Local-only transitive parents: no index (emit-time never had
        // cross-file resolution) and rails masked off — a class is not
        // a descendant of the rail it looks in for trigger gating.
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
        (uses, parents, framework)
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
        if let Some(row) = self.pack.use_row_covering(&r.span).filter(|row| row.binds_in(table)) {
            return vec![row.name.clone()];
        }
        match self.use_map_in(r.span.start, r.scope) {
            Some(map) => map.free_name_ladder(table, &r.target_name, self.free_name_lookup()),
            None => bare(),
        }
    }

    /// How this file's language looks a bare free name up.
    pub fn free_name_lookup(&self) -> crate::model::conventions::FreeNameLookup {
        crate::model::conventions::conventions_of(&self.language).free_names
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
        self.filed_as(identity).find(|s| table.holds(s, self.names()))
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
        self.free_name_symbol(r).map(declared_name).or_else(|| self.free_names_declared(r, index).into_iter().next())
    }

    /// `free_name_declared` and every other name `r` may resolve to: a module
    /// that imports a name on the paths of a branch has it from any of them.
    pub fn free_names_declared(&self, r: &Ref, index: Option<&dyn CrossFileLookup>) -> Vec<QualifiedName> {
        let Some(table) = r.free_name_table() else { return Vec::new() };
        let here = self.free_name_symbol(r);
        let mut out: Vec<QualifiedName> = here.map(declared_name).into_iter().collect();
        let Some(index) = index else { return out };
        let named = here.map_or_else(|| self.free_name_identities(r), |sym| vec![self.linkage_identity(sym).into_owned()]);
        let declared = |(identity, files): (String, Vec<std::sync::Arc<CachedModule>>)| {
            files.iter().find_map(|c| index.symbols_present(c).declared_free_name(table, &identity).map(declared_name))
        };
        let found = named.iter().map(|identity| free_name_files(index, identity, self.names()).found.into_iter().filter_map(declared).collect::<Vec<_>>());
        for name in found.into_iter().find(|names| !names.is_empty()).unwrap_or_default() {
            if !out.contains(&name) {
                out.push(name);
            }
        }
        out
    }

    /// The class a call-shaped token names, for a use-map language where
    /// calling a class constructs it (python's `from m import User`,
    /// `User()`; `NameSpellings::class_call`): the token's spelled
    /// identity, or the one it is re-exported from, when a class is declared
    /// under it here or in a file the index holds. `None` leaves the token a call — always, in a language
    /// that constructs with syntax of its own (PHP's `new`).
    pub fn class_named_by_call(&self, r: &Ref, index: Option<&dyn CrossFileLookup>) -> Option<String> {
        self.pack.names.class_call_sep()?;
        let identity = self.spelled_identity(r);
        if self.find_type_decl(&identity).is_some() {
            return Some(identity);
        }
        let index = index?;
        let found = free_name_files(index, &identity, self.names()).found;
        found.into_iter().find(|(class, files)| files.iter().any(|c| index.symbols_present(c).find_type_decl(class).is_some())).map(|(class, _)| class)
    }

    /// This file's own Package/Class declaration filed under `identity` —
    /// an exact lookup, never a leaf match: for a namespaced pack the
    /// symbol carries the FQN, for Perl the package name IS the identity.
    pub fn find_type_decl(&self, identity: &str) -> Option<Span> {
        self.symbols.types_named(identity).next().map(|s| s.selection_span)
    }

    /// This file's own class declaration whose leaf is `leaf`, under any
    /// namespace: what a widened candidate stands in with.
    pub fn declared_class_with_leaf(&self, leaf: &str) -> Option<&Symbol> {
        self.symbols().types_with_leaf(leaf, self.names()).find(|s| s.kind == SymKind::Class)
    }

    /// Each class, function and constant this file names that nothing here or
    /// in the index declares under the names it may denote, with the one of
    /// the same leaf that stands in for it, where there is one. With none,
    /// it is said only where the name would be known ([`Self::settle_missing`]).
    pub fn undeclared_references(&self, index: &dyn CrossFileLookup) -> Vec<UndeclaredRef> {
        if self.names().use_map_sep().is_none() {
            return Vec::new();
        }
        let mut verdicts: HashMap<(NameTable, Vec<String>), Option<Option<String>>> = HashMap::new();
        let (mut out, mut missing, mut asked) = (Vec::new(), Vec::new(), Vec::new());
        for r in self.refs().every() {
            let (table, named) = match (r.kind == RefKind::PackageRef, r.free_name_table()) {
                (true, _) => (NameTable::Class, vec![self.spelled_identity(r)]),
                (false, Some(table)) => (table, self.free_name_identities(r)),
                (false, None) => continue,
            };
            if r.access == AccessKind::Test {
                asked.extend(named.into_iter().map(|name| (table, name)));
                continue;
            }
            let Some(first) = named.first().cloned() else { continue };
            let verdict = verdicts.entry((table, named.clone())).or_insert_with(|| {
                if table == NameTable::Class {
                    if self.find_type_decl(&first).is_some() {
                        return None;
                    }
                    let stands_in = widened_class_stand_ins(index, &first, self.names()).into_iter().next().map(|w| w.class);
                    return match stands_in.is_none() && index.holds_class(&first, Acquire::Land) {
                        true => None,
                        false => Some(stands_in),
                    };
                }
                if named.iter().any(|id| self.declared_free_name(table, id).is_some()) {
                    return None;
                }
                let (decls, widened) = callee_declarations(index, table, &named, self.names(), self.free_name_lookup());
                match (decls.into_iter().next(), widened) {
                    (Some(_), false) => None,
                    (Some(d), true) => Some(Some(d.identity)),
                    (None, _) => Some(None),
                }
            });
            match verdict {
                Some(Some(stands_in)) => out.push(UndeclaredRef {
                    span: r.span,
                    table,
                    named: first,
                    stands_in: Some(stands_in.clone()),
                    namesakes: Namesakes::None,
                    in_comment: r.access == AccessKind::Mention,
                    global: false,
                }),
                // TODO(unknown-constants): a constant is often declared under
                // a computed name (`define($name, …)`), which nothing records.
                Some(None) if table == NameTable::Constant => {}
                Some(None) => missing.push(Missing { r, table, named }),
                None => {}
            }
        }
        if !missing.is_empty() {
            self.settle_missing(missing, &asked, index, &mut out);
        }
        out
    }

    /// Those of `missing` that are missing for certain. A name is not said
    /// to be where this file asks if it is there (one of `asked`); where its
    /// namespace has no known name, so what declares it is not installed;
    /// in the global namespace, unless all that is installed is known; for
    /// its case alone; where a newer version of the language has it, which
    /// code for both asks first; where it is a namespace (`use
    /// Doctrine\ORM\Mapping;`); or where a comment means a constant.
    fn settle_missing(
        &self,
        missing: Vec<Missing<'_>>,
        asked: &[(NameTable, String)],
        index: &dyn CrossFileLookup,
        out: &mut Vec<UndeclaredRef>,
    ) {
        let seen = index.names_seen();
        let Some(later) = seen.language else { return };
        let names = self.names();
        let parts = |name: &str| {
            let (namespace, leaf) = split_qualified(name, names);
            (namespace.unwrap_or_default().to_lowercase(), leaf.to_lowercase())
        };
        let mut there: HashMap<(NameTable, String), bool> = HashMap::new();
        let mut namespaces: HashMap<String, bool> = HashMap::new();
        let mut namesakes: HashMap<(NameTable, String), Namesakes> = HashMap::new();
        for m in &missing {
            for name in &m.named {
                let (namespace, leaf) = parts(name);
                there.insert((m.table, name.to_lowercase()), false);
                there.insert((NameTable::Constant, leaf.clone()), false);
                namespaces.insert(namespace, false);
                namespaces.insert(name.to_lowercase(), false);
                namesakes.insert((m.table, leaf), Namesakes::None);
            }
        }
        for (table, name) in asked.iter().map(|(t, n)| (t, n)).chain(later.names.iter().map(|(n, t)| (t, n))) {
            there.entry((*table, name.to_lowercase())).and_modify(|t| *t = true);
        }
        let mut meet = |mut name: &str| {
            while let (Some(namespace), _) = split_qualified(name, names) {
                if let Some(known) = namespaces.get_mut(&namespace.to_lowercase()) {
                    *known = true;
                }
                name = namespace;
            }
        };
        for section in self.namespace_ranges.iter() {
            meet(&format!("{}{}", section.namespace, names.use_map_sep().unwrap_or_default()));
        }
        index.for_each_filed_name(&mut |name, table, _| {
            there.entry((table, name.to_lowercase())).and_modify(|t| *t = true);
            meet(name);
            let leaf = split_qualified(name, names).1.to_lowercase();
            namesakes.entry((table, leaf)).and_modify(|held| match held {
                Namesakes::None => *held = Namesakes::One(name.to_string()),
                Namesakes::One(one) if one != name => *held = Namesakes::Several,
                _ => {}
            });
        });
        namespaces.insert(String::new(), seen.installed);
        out.extend(missing.into_iter().filter_map(|m| {
            let in_comment = m.r.access == AccessKind::Mention;
            let is_there = |table, name: &str| there.get(&(table, name.to_lowercase())).is_some_and(|t| *t);
            let imports = self.pack.use_row_covering(&m.r.span).is_some();
            let missing = m.named.iter().all(|name| {
                let (namespace, leaf) = parts(name);
                namespaces[&namespace]
                    && !is_there(m.table, name)
                    && !(imports && namespaces[&name.to_lowercase()])
                    && !(in_comment && is_there(NameTable::Constant, &leaf))
            });
            // The name it falls back to is the one missing everywhere.
            let named = m.named.last().filter(|_| missing)?.clone();
            let namesakes = namesakes[&(m.table, parts(&named).1)].clone();
            let global = parts(&named).0.is_empty();
            Some(UndeclaredRef { span: m.r.span, table: m.table, named, stands_in: None, namesakes, in_comment, global })
        }));
    }

    /// The namespace this file's own `class LEAF` declaration carries
    /// (`None` package = the global namespace, spelled `""`). `None` when
    /// the file declares no such class.
    pub fn declared_class_namespace(&self, leaf: &str) -> Option<String> {
        self.declared_class_with_leaf(leaf).map(|s| s.package.clone().unwrap_or_default())
    }

    /// The namespace `leaf` means AS SEEN FROM this file — the use-map
    /// pins' answer (`UseMapPins::namespace_of`: the file's own declaration,
    /// its `use` rows with aliases honored, its qualified spellings, and its
    /// own namespace for a leaf it spells bare). `None` = the file makes no
    /// claim, and every consumer of the pin stands down.
    #[cfg(test)]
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
        UseMap::at(&self.pack.use_rows, &self.namespace_ranges, &self.scopes, &self.pack.names, site, &self.symbols)
    }

    /// How code at `site` writes `name` of `table`, where `declared` says
    /// which other names of the table exist.
    pub fn spelling_at(
        &self,
        site: Point,
        table: NameTable,
        name: &QualifiedName,
        declared: &dyn Fn(&QualifiedName) -> bool,
    ) -> SpelledAt {
        let Some(map) = self.use_map_at(site) else { return SpelledAt::As(name.leaf.clone()) };
        if let Some(bound) = map.bound_as(table, name) {
            return SpelledAt::As(bound.to_string());
        }
        let lookup = crate::model::conventions::conventions_of(&self.language).free_names;
        let ladder = map.ladder(table, &name.leaf, lookup);
        let means = ladder.iter().find(|q| *q == name || declared(q));
        if means == Some(name) {
            return SpelledAt::As(name.leaf.clone());
        }
        // Bound to another name, or meaning one this file declares or reads
        // by it: an import would change what that code says.
        let taken = map.binds(table, &name.leaf)
            || means.is_some_and(|q| {
                self.declared_free_name(table, &q.identity(map.sep)).is_some()
                    || self.refs_named(&name.leaf).any(|r| {
                        r.target_name == name.leaf
                            && !contains_point(&r.span, site)
                            && r.free_name_table().unwrap_or(NameTable::Class) == table
                            && (table != NameTable::Class || r.kind == RefKind::PackageRef)
                    })
            });
        match taken {
            true => SpelledAt::As(format!("{}{}", map.sep, name.identity(map.sep))),
            false => SpelledAt::Imported,
        }
    }

    /// How code at `site` writes `sym` of this file, where it is a class or
    /// a free name a spelling there reaches.
    pub fn written_at(&self, site: Point, sym: &Symbol) -> Option<String> {
        let sep = self.names().use_map_sep()?;
        let table = NameTable::of(sym)?;
        let identity = self.linkage_identity(sym);
        let (namespace, leaf) = crate::model::conventions::split_qualified(&identity, self.names());
        let name = QualifiedName::new(namespace.unwrap_or_default(), leaf);
        let declared = |q: &QualifiedName| self.declared_free_name(table, &q.identity(sep)).is_some();
        match self.spelling_at(site, table, &name, &declared) {
            SpelledAt::As(written) => Some(written),
            SpelledAt::Imported => None,
        }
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

    /// What the name `leaf` of `module` may be where this file is `module`:
    /// what its imports bind it to, else that name in each module it binds
    /// every name of, the last import's first.
    pub fn member_named(&self, module: &str, leaf: &str) -> MemberNames {
        let Some(sep) = self.pack.names.use_map_sep() else { return MemberNames::default() };
        let bound = member_rows(&self.pack.use_rows, &crate::model::conventions::join_qualified(module, leaf, sep), sep);
        if !bound.names.is_empty() {
            return bound;
        }
        let this = self.pack.file_module.as_ref().is_some_and(|m| m.identity(sep) == module);
        let from = self.reexport_modules.iter().rev().filter(|_| this);
        MemberNames { names: from.map(|m| crate::model::conventions::join_qualified(m, leaf, sep)).collect(), any: false }
    }

    /// `use_map_at` for a spelling whose scope is in hand — a ref's, which
    /// extraction minted (a header's code, a base class's, is the header
    /// scope's, outside the def's own).
    fn use_map_in(&self, site: Point, scope: ScopeId) -> Option<UseMap<'_>> {
        UseMap::in_scope(&self.pack.use_rows, &self.namespace_ranges, &self.scopes, &self.pack.names, site, scope, &self.symbols)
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
        for row in self.pack.use_rows.iter().filter(|r| r.binds_in(NameTable::Class)) {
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
        for s in self.symbols().every() {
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
        for r in self.refs().every() {
            // an import row's own leaf is not the file spelling the name
            if self.pack.in_import_row(&r.span) {
                continue;
            }
            match &r.kind {
                RefKind::PackageRef | RefKind::FunctionCall | RefKind::ImportedName | RefKind::Bareword => {
                    spelled.insert(r.unqualified_target_name(self.names()).to_string());
                }
                RefKind::MethodCall { invocant, .. } | RefKind::FieldAccess { invocant, .. } => {
                    let Some(t) = invocant.as_name() else { continue };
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

/// The namespace and name a function or constant is declared under.
fn declared_name(sym: &Symbol) -> QualifiedName {
    QualifiedName::new(sym.package.as_deref().unwrap_or_default(), &sym.name)
}
