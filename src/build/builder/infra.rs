//! Walk infrastructure: scope stack, symbol/ref minting, package-range
//! tracking, coderef return-edge derivation, and call-argument extraction.

use super::*;

impl<'a> Builder<'a> {
    // ---- Scope management ----

    /// Open the scope `node` spans. The node carries it (`scope_opened`),
    /// which is how every later lookup finds it.
    pub(super) fn push_scope(&mut self, kind: ScopeKind, node: Node<'a>, package: Option<String>) -> ScopeId {
        let span = node_to_span(node);
        let id = ScopeId(self.next_scope_id);
        if let Some(n) = self.syntax.lift(node) {
            self.scope_opened[n.id().index()] = id.0;
        }
        self.next_scope_id += 1;
        let parent = self.scope_stack.last().copied();
        let pkg = package.or_else(|| {
            // Inherit package from current state or parent
            self.current_package.clone().or_else(|| {
                parent.and_then(|p| self.scopes[p.0 as usize].package.clone())
            })
        });
        self.scopes.push(Scope {
            id,
            parent,
            kind,
            span,
            owner: None,
            implicit_receiver: false,
            runs_on: None,
            closed: false,
            in_place: false,
            captures: Vec::new(),
            direct: false,
            hints: Vec::new(),
            package: pkg,
        });
        self.scope_stack.push(id);
        id
    }

    pub(super) fn pop_scope(&mut self) -> Option<ScopeId> {
        self.scope_stack.pop()
    }

    /// Switch `hint` from the end of `span` on, in the scope `span` sits in.
    pub(super) fn switch_hint(&mut self, span: Span, hint: crate::model::file_analysis::LexicalHint, on: bool) {
        let scope = self.scope_at_point(span.start);
        self.scopes[scope.0 as usize]
            .hints
            .push(crate::model::file_analysis::HintSwitch { at: span.end, hint, on });
    }

    pub(super) fn current_scope(&self) -> ScopeId {
        *self.scope_stack.last().expect("scope stack empty")
    }

    /// Package/class name surrounding `node`. Reads the innermost
    /// containing scope's `package` field — set on both
    /// `package Foo;` and `class Foo { … }` entries, so this works
    /// for either flavor of class declaration. Post-walk,
    /// `self.current_package` is stale (it holds the walk's
    /// last-opened package, not the one containing the node).
    pub(super) fn package_for_node(&self, node: Node<'a>) -> Option<String> {
        let scope_id = self.scope_of(node);
        let mut cur = Some(scope_id);
        while let Some(sid) = cur {
            let s = &self.scopes[sid.0 as usize];
            if let Some(ref pkg) = s.package {
                return Some(pkg.clone());
            }
            cur = s.parent;
        }
        None
    }

    /// A bare `shift` consumes `@_`'s head: from the call's end the window
    /// is the tail. Recorded here with the arms it lies in and laid by
    /// `seed_arg_window`, which knows the window it opened.
    pub(super) fn consume_arg_head(&mut self, node: Node<'a>) {
        let Some(scope) = self.enclosing_sub_scope() else { return };
        let arms = super::control::arms_around(self.syntax, self.control_roles(), node);
        self.arg_head_consumes.push((scope, node.end_position(), arms));
    }

    /// Seed `scope`'s argument window at `span` with `window`, then the
    /// window wherever a shift changes it. A shift is counted at a point
    /// after it when the point lies in every arm the shift does; it is not
    /// counted in another arm of a construct that runs one arm only (the
    /// `else` of `ref $_[0] ? ref shift : shift`); anywhere else it may or
    /// may not have run, so the window is unknown. The window's values are
    /// the builder's own, so its tails are computed here, never read back
    /// from the bag.
    // TODO(source-order-fold): evaluate making the variable fold latest-wins
    // by source position (on the whole-program branch, design/whole-program-residuals.md);
    // a late seed would then lose to the shifts below it and this replay goes.
    pub(super) fn seed_arg_window(&mut self, scope: ScopeId, span: Span, window: Vec<InferredType>, guess: Option<InvocantGuess>) {
        self.push_arg_window(scope, span, window.clone(), Some(0), guess.as_ref());
        let consumes: Vec<(Point, Vec<super::control::ArmAround>)> =
            self.arg_head_consumes.iter().filter(|(s, ..)| *s == scope).map(|(_, at, arms)| (*at, arms.clone())).collect();
        // Where the window may change: after each shift, and where each arm
        // and construct around one ends.
        let mut points: Vec<Point> = consumes
            .iter()
            .flat_map(|(at, arms)| std::iter::once(*at).chain(arms.iter().flat_map(|a| [a.arm.end, a.construct.end])))
            .collect();
        points.sort();
        points.dedup();
        let inside = |s: Span, p: Point| s.start <= p && p < s.end;
        for p in points {
            let mut counted: Option<u32> = Some(0);
            for (at, arms) in consumes.iter().filter(|(at, _)| *at <= p) {
                let _ = at;
                match arms.iter().take_while(|a| !inside(a.arm, p)).last() {
                    None => counted = counted.map(|k| k + 1),
                    Some(a) if a.exclusive && inside(a.construct, p) => {}
                    Some(_) => counted = None,
                }
            }
            let (tail, from) = match counted {
                Some(k) => (window.iter().skip(k as usize).cloned().collect(), Some(k)),
                None => (Vec::new(), None),
            };
            self.push_arg_window(scope, Span { start: p, end: p }, tail, from, guess.as_ref());
        }
    }

    /// `@_` at `span` is `window` as the sub states it, and — where `from`
    /// knows its position — what a call passes from slot `from` on past it
    /// (`ReturnExpr::Passed`, resolved only under a call). Every parameter
    /// binding reads `@_` positionally, so this one fact is each parameter's.
    // TODO(arg-window-writes): a write to `@_` itself (`@_ = (…)`, `local
    // @_`) retires the TC window but not the `Passed` one standing before it,
    // so a call still reads its own arguments past such a write. Owner rule:
    // the write mints a `Passed { from: None }` at its site, as a `shift`
    // that may not have run does.
    fn push_arg_window(&mut self, scope: ScopeId, span: Span, window: Vec<InferredType>, from: Option<u32>, guess: Option<&InvocantGuess>) {
        use crate::model::witnesses::{BoundType, Evidence, Extent, ReturnExpr, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        // The head the sub states, then whatever else a call passes: the
        // window's length is not known.
        let window_of = |head: &[InferredType]| {
            InferredType::Sequence(crate::model::file_analysis::Seq::new(
                head.iter().cloned().map(crate::model::file_analysis::Held::new).collect(),
                vec![crate::model::file_analysis::Held::new(InferredType::Unknown)],
                Vec::new(),
                crate::model::file_analysis::ListForm::Values,
            ))
        };
        let stated = window_of(&window);
        // Where the guess does not hold the window states no head.
        let otherwise = (!window.is_empty()).then(|| WitnessPayload::InferredType(window_of(&[])));
        self.push_value_witness("@_".into(), scope, span.start, guessed(WitnessPayload::InferredType(stated.clone()), otherwise, guess));
        // No caller passed what the sub states, so it is also an assumed
        // bound: a guard on `$_[0]` tests what a caller passed, never the
        // guess (docs/adr/declared-bounds.md §Assumed bounds).
        self.push_witness(Witness {
            attachment: WitnessAttachment::Variable { name: "@_".into(), scope },
            source: WitnessSource::Builder("assumed_invocant".into()),
            payload: guessed(
                WitnessPayload::Bound { ty: BoundType::Type(stated), evidence: Evidence::Assumed, extent: Extent::Entry },
                (!window.is_empty()).then(|| WitnessPayload::Bound { ty: BoundType::Type(window_of(&[])), evidence: Evidence::Assumed, extent: Extent::Entry }),
                guess,
            ),
            span: Span { start: span.start, end: span.start },
        });
        self.push_witness(Witness {
            attachment: WitnessAttachment::Variable { name: "@_".into(), scope },
            source: WitnessSource::Builder("arg_window".into()),
            // A guessed head is no statement: it lives only under its
            // question, so nothing reads it (the file's demand, for one)
            // where the guess does not hold.
            payload: WitnessPayload::ReturnExpr(ReturnExpr::Passed { from, known: if guess.is_some() { Vec::new() } else { window } }),
            span: Span { start: span.start, end: span.start },
        });
    }

    /// The statement a read at `node` is evaluated before though the source
    /// writes it first (`docs/adr/flow-narrowing.md` §Evaluation order): the
    /// innermost modifier whose head holds `node` names it, unless a callable
    /// between them runs the read later, when it is called.
    // TODO(nested-modifier-skips): a read in a head nested in another head
    // (`$o = Bar->new if do { 1 if $o->alive }`) is evaluated before both
    // statements; a `ReadPoint` skips one, so the outer one still reaches it.
    fn statement_run_before(&self, node: crate::cst::SyntaxNode<'_, 'a>) -> Option<Span> {
        let mut below: Option<Node<'a>> = None;
        for n in self.syntax.climb_in_file(node) {
            let kind: Kind = n.kind_of();
            if crate::cst::is_callable_boundary(kind) {
                return None;
            }
            if crate::cst::MODIFIER_KINDS.contains(&kind) {
                if let Some((stmt, head)) = crate::cst::modifier_runs_head_first(n.ts()) {
                    if below == Some(head) {
                        return Some(node_to_span(stmt));
                    }
                }
            }
            below = Some(n.ts());
        }
        None
    }

    /// The statement a read of `node` is evaluated before, if any.
    pub(super) fn runs_before(&self, node: Node<'a>) -> Option<Span> {
        self.statement_run_before(self.syntax.lift(node)?)
    }

    /// The order fact a ref or deref site minted for `node` carries.
    pub(super) fn evaluated_before(&self, node: Node<'a>) -> Option<Box<Span>> {
        self.skipped_statement(node).map(Box::new)
    }

    /// As [`Self::evaluated_before`], for a site that holds only its span (a
    /// plugin's emission, a word of a string list): the span's node is the
    /// smallest one holding it.
    pub(super) fn evaluated_before_span(&self, span: Span) -> Option<Box<Span>> {
        self.statement_run_before(self.syntax.covering(span.start, span.end)?).map(Box::new)
    }

    /// Where a read of `node` asks.
    pub(super) fn read_point_of(&self, node: Node<'a>) -> crate::model::witnesses::ReadPoint {
        crate::model::witnesses::ReadPoint { at: node.start_position(), skips: self.skipped_statement(node) }
    }

    /// The scope `node` sits in: the nearest scope its arena chain opens
    /// (its own included), the file scope when the walk has opened none
    /// there yet.
    /// The control document's roles, read over the file on first use.
    pub(super) fn control_roles(&self) -> &control::ControlRoles<'a> {
        self.control_roles.get_or_init(|| control::ControlRoles::new(self.source))
    }

    pub(super) fn scope_of(&self, node: Node<'a>) -> ScopeId {
        self.syntax.lift(node).map_or(ScopeId(0), |n| self.scope_up_from(n))
    }

    /// The scope a reader holding only a point is in: the smallest node
    /// holding the point, then [`Self::scope_of`]'s climb.
    pub(super) fn scope_at_point(&self, point: Point) -> ScopeId {
        self.syntax.covering(point, point).map_or(ScopeId(0), |n| self.scope_up_from(n))
    }

    fn scope_up_from(&self, node: crate::cst::SyntaxNode<'_, 'a>) -> ScopeId {
        self.syntax
            .climb_in_file(node)
            .find_map(|n| Some(self.scope_opened[n.id().index()]).filter(|&s| s != u32::MAX))
            .map_or(ScopeId(0), ScopeId)
    }

    // ---- Symbol/Ref creation ----

    pub(super) fn add_symbol(&mut self, name: String, kind: SymKind, span: Span, selection_span: Span, detail: SymbolDetail) -> SymbolId {
        self.add_symbol_ns(name, kind, span, selection_span, detail, Namespace::Language)
    }

    /// Where parameter `var` of the callable owning `scope` is bound — the
    /// site its `ParamInfo` carries. `None` when the scope owns no callable
    /// or the callable declares no such parameter (a `$_[0]` read).
    pub(super) fn binding_site_of(&self, var: &str, scope: ScopeId) -> Option<Point> {
        let owner = self.scopes.get(scope.0 as usize)?.owner?;
        match &self.symbols[owner.0 as usize].detail {
            SymbolDetail::Sub { params, .. } => params.iter().find(|p| p.name == var)?.binding_site,
            _ => None,
        }
    }

    /// The callable whose body holds `at`, a named sub or an anonymous one.
    pub(super) fn enclosing_callable(&self, at: Point) -> Option<SymbolId> {
        crate::model::file_analysis::owning_callable(&self.scopes, Some(self.scope_at_point(at)))
    }

    /// Push the body scope of callable `owner`, recording the pairing both
    /// ways (`Scope::owner`, `owner_scope`).
    pub(super) fn push_callable_scope(&mut self, kind: ScopeKind, decl: Node<'a>, owner: SymbolId) -> ScopeId {
        let id = self.push_scope(kind, decl, None);
        self.scopes[id.0 as usize].owner = Some(owner);
        self.owner_scope.insert(owner, (id, decl));
        id
    }

    /// Record that `a` and `b` were minted from one declaration token
    /// (`Symbol::declared_with`), each way.
    pub(super) fn pair_co_declared(&mut self, a: SymbolId, b: SymbolId) {
        self.symbols[a.0 as usize].declared_with = Some(b);
        self.symbols[b.0 as usize].declared_with = Some(a);
    }

    pub(super) fn add_symbol_ns(
        &mut self,
        name: String,
        kind: SymKind,
        span: Span,
        selection_span: Span,
        detail: SymbolDetail,
        namespace: Namespace,
    ) -> SymbolId {
        let pkg = self.current_package.clone();
        self.add_symbol_in_package(name, kind, span, selection_span, detail, namespace, pkg)
    }

    /// `add_symbol` with an explicit package override. Cross-package
    /// glob installs (`*{'DateTime::'.$sub} = …`) name a target package
    /// in the glob string that differs from `current_package` (the file
    /// declares e.g. `package DateTime::PP`). The synthesized tail
    /// (`_ymd2rd`) must be keyed under the *named* package so
    /// `Member{DateTime, _ymd2rd}` resolves — not the file's
    /// own package. Every other caller keeps `current_package` via
    /// `add_symbol_ns`.
    pub(super) fn add_symbol_in_package(
        &mut self,
        name: String,
        kind: SymKind,
        span: Span,
        selection_span: Span,
        detail: SymbolDetail,
        namespace: Namespace,
        package: Option<String>,
    ) -> SymbolId {
        let scope = self.current_scope();
        self.add_symbol_in_scope(scope, name, kind, span, selection_span, detail, namespace, package)
    }

    /// `add_symbol_in_package` into an explicit scope — for post-walk
    /// minting, after the scope stack has unwound.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn add_symbol_in_scope(
        &mut self,
        scope: ScopeId,
        name: String,
        kind: SymKind,
        span: Span,
        selection_span: Span,
        detail: SymbolDetail,
        namespace: Namespace,
        package: Option<String>,
    ) -> SymbolId {
        let id = SymbolId(self.next_symbol_id);
        self.next_symbol_id += 1;
        if matches!(kind, SymKind::Variable | SymKind::Field) {
            self.var_decls.entry(name.clone()).or_default().entry(scope).or_default().push(id);
        }
        // Perl says "this constructs", "this is internal", "the runtime
        // calls this" and "this is called on the class" with names and
        // nothing else, so the conventions are read here, at the mint, and
        // consumers ask the flags.
        let flags = crate::model::conventions::sub_flags(kind, &name, &detail);
        // Every symbol attaches to the current lexical scope. Package
        // context lives separately in `namespace_ranges`; the variable
        // resolver gates `our` decls by package match at lookup time
        // (so bare `$version` from a sibling `package main;` doesn't
        // reach a Calculator-package `our $version`).
        self.symbols.push(Symbol {
            id,
            name,
            kind,
            span,
            selection_span,
            scope,
            package,
            detail,
            namespace,
            presentation: Default::default(),
            attributes: Vec::new(),
            flags,
            member_space: None,
            declared_with: None,
            deref_stack: Vec::new(),
            // Perl carries params in `SymbolDetail::Sub`; `param_arity()`
            // reads them. No pack-minted arity here.
            arity: None,
            in_force: None,
        });
        id
    }

    /// The just-minted symbol's presentation, for the synthesis sites
    /// that stamp policy (hidden twins, plugin display/label). SymbolId
    /// is the positional index, so this is O(1).
    pub(super) fn presentation_mut(
        &mut self,
        id: SymbolId,
    ) -> &mut crate::model::file_analysis::Presentation {
        &mut self.symbols[id.0 as usize].presentation
    }

    // ---- Namespace-lane tracking ----

    /// Record a `package Foo;` / `class Foo;` (statement form): in force to
    /// the end of the `{ … }` block it is written in (the file, at top
    /// level), until a successor at the same block depth ends it.
    pub(super) fn open_statement_package_range(&mut self, name: String, start: Point) {
        let region_end = self.package_regions.last().copied().unwrap_or_else(|| {
            self.scope_stack.first().map(|id| self.scopes[id.0 as usize].span.end).unwrap_or(start)
        });
        let depth = self.package_regions.len();
        self.open_sections.open_statement(&mut self.namespace_ranges, name, start, region_end, depth);
    }

    /// Record a `package Foo { … }` / `class Foo { … }` (block form). Block
    /// forms do NOT supplant any statement-form range that brackets them:
    /// `package Foo; package Bar { … }` leaves Foo covering everything
    /// outside the Bar block.
    pub(super) fn push_block_package_range(&mut self, name: String, span: Span) {
        crate::model::file_analysis::OpenSections::push_block(&mut self.namespace_ranges, name, span);
    }

    /// The package in force at `point`, as the walk has recorded it so
    /// far — `FileAnalysis::package_at`'s answer for Perl, before the
    /// analysis exists.
    pub(super) fn package_at_pos(&self, point: Point) -> Option<&str> {
        crate::model::file_analysis::namespace_range_at(&self.namespace_ranges, point).map(|r| r.namespace.as_str())
    }

    /// The import scope in force at `point` — the namespace lane's package,
    /// as `FileAnalysis::import_scope_at` reads it. Asked by position, never
    /// by the walk's `current_package`: a deferred or fold-phase read sees
    /// whichever package the walk last left.
    pub(super) fn import_scope_at(&self, point: Point) -> crate::model::file_analysis::ImportScope<'_> {
        crate::model::file_analysis::ImportScope::in_package(
            self.package_at_pos(point).unwrap_or(crate::model::conventions::PERL_ROOT_PACKAGE),
        )
    }

    pub(super) fn add_ref(&mut self, kind: RefKind, span: Span, target_name: String, access: AccessKind) {
        self.add_bound_ref(kind, span, target_name, access, None);
    }

    /// A qualified name's package part is a reference to that package
    /// (`Foo::Bar` in `Foo::Bar::baz()`): the narrowest token (rule #7)
    /// beside the name's own tail ref, so goto-def, references and rename
    /// of the package reach it as they reach `Foo::Bar->new`.
    pub(super) fn add_qualifier_ref(&mut self, node: Node<'a>, text: &str) {
        if let Some((span, qualifier)) = crate::cst::fq_qualifier_span(node, text)
            .filter(|(_, q)| crate::model::conventions::qualifier_names_a_package(q))
        {
            self.add_ref(RefKind::PackageRef, span, qualifier.to_string(), AccessKind::Read);
        }
    }

    /// `add_ref` for a ref cut from `node`, whose order is `node`'s: a span
    /// cut down to nothing (the empty tail of `%::`) sits between two nodes
    /// and names neither.
    pub(super) fn add_ref_in(
        &mut self,
        node: Node<'a>,
        kind: RefKind,
        span: Span,
        target_name: String,
        access: AccessKind,
    ) {
        let evaluated_before = self.evaluated_before(node);
        self.push_ref(kind, span, target_name, access, None, evaluated_before);
    }

    /// `add_ref` with a walk-time resolution outcome already in hand (a
    /// `FunctionCall` package pin, a plugin-declared owner).
    pub(super) fn add_bound_ref(
        &mut self,
        kind: RefKind,
        span: Span,
        target_name: String,
        access: AccessKind,
        binding: Option<crate::model::file_analysis::RefBinding>,
    ) {
        let evaluated_before = self.evaluated_before_span(span);
        self.push_ref(kind, span, target_name, access, binding, evaluated_before);
    }

    /// A bare word in value position (`throw_io;`), pinned as `throw_io()`
    /// would be; whether it calls is resolution's answer
    /// (`FileAnalysis::resolved_kind`).
    pub(super) fn add_bareword_ref(
        &mut self,
        span: Span,
        target_name: String,
        binding: Option<crate::model::file_analysis::RefBinding>,
    ) {
        self.add_bound_ref(RefKind::Bareword, span, target_name, AccessKind::Read, binding);
    }

    fn push_ref(
        &mut self,
        kind: RefKind,
        span: Span,
        target_name: String,
        access: AccessKind,
        binding: Option<crate::model::file_analysis::RefBinding>,
        evaluated_before: Option<Box<Span>>,
    ) {
        self.refs.push(Ref {
            kind,
            span,
            scope: self.current_scope(),
            target_name,
            access,
            binding,
            folded_from: None,
            arg_count: None,
            evaluated_before,
        });
    }

    // ---- Plugin dispatch helpers ----

    /// Normalize a call's `arguments` field into a flat list of argument
    /// nodes. Tree-sitter-perl wraps multi-arg lists in `list_expression`;
    /// single-arg calls present the arg directly.
    pub(super) fn extract_call_args(&self, call_node: Node<'a>) -> Vec<Node<'a>> {
        crate::cst::call_args(call_node)
    }

    /// The FLAT positional arg sequence plugins see — all grouping peeled.
    /// `has 'x' => (is => 'ro')`, `has 'x', is => 'ro'`, and the lisp-y
    /// `has(('x' => (is => ('ro'))))` are the same keyval sequence; only the
    /// parenthesization differs, and `list_expression`/`parenthesized_expression`
    /// are pure grouping in Perl. Delegates the recursive splice to the one
    /// `cst::flatten_list` primitive (shared with hash/array literals and
    /// pair walking); a non-group arg passes through whole. Plugin-facing
    /// view ONLY — arity stays on the un-peeled `extract_call_args`.
    pub(super) fn flat_call_args(&self, args_raw: Vec<Node<'a>>) -> Vec<Node<'a>> {
        let mut out = Vec::new();
        for n in args_raw {
            if crate::cst::is_list_literal(n) {
                crate::cst::flatten_list(n, &mut out);
            } else {
                out.push(n);
            }
        }
        out.into_iter().filter(|n| n.is_named()).collect()
    }

    /// Single derivation site for a CodeRef-shaped value's
    /// `return_edge`, given the source node. Used by `expr_payload`
    /// when emitting the bag witness for `anonymous_subroutine_expression`
    /// / `refgen_expression` — the bag is canonical and there's no
    /// second consumer that bypasses it.
    ///
    /// Three recognized shapes:
    ///   - `anonymous_subroutine_expression` → `Symbol(sub_id)`,
    ///     looked up in `anon_sub_symbols`. The bag's
    ///     symbol-keyed reducers (`ReturnExprReducer`,
    ///     `SubReturnReducer`) all see anon subs the same way they
    ///     see named subs — uniform attachment shape, no
    ///     special-case for "this is anonymous."
    ///     The symbol carries the body's return arms (`record_sub_tail`),
    ///     so an anon sub's return is read exactly as a named sub's.
    ///   - `__SUB__` → `Symbol` of the callable it runs in.
    ///   - `refgen_expression` (`\&foo`, `\&Foo::bar`,
    ///     `\&$const_folded`) → `Member { package, name }`.
    ///     Bag's MRO + `module_index` machinery resolves it,
    ///     including cross-file. Bare names default `class` to
    ///     the current package; qualified names split at the
    ///     last `::`. `\&$var` with a non-const-foldable name
    ///     returns `None`.
    ///
    /// Other node kinds return `None` (caller decides whether to
    /// wrap the result in `CodeRef { return_edge: None }` for
    /// opaque-coderef sources or fall through entirely).
    pub(super) fn coderef_return_edge_for(
        &self,
        node: Node<'a>,
    ) -> Option<crate::model::witnesses::WitnessAttachment> {
        match node.kind_of() {
            Kind::AnonymousSubroutineExpression => {
                // The only caller (`expr_payload`) mints the symbol first.
                self.anon_sub_symbols
                    .get(&self.syntax.lift(node)?.id())
                    .map(|sym_id| crate::model::witnesses::WitnessAttachment::Symbol(*sym_id))
            }
            Kind::RefgenExpression => {
                let names = self.extract_names_from_refgen(node);
                let raw = names.into_iter().next()?;
                let (class, name) = match crate::model::file_analysis::split_qualified(&raw, &crate::model::conventions::PERL_SPELLINGS) {
                    (Some(c), n) => (c.to_string(), n.to_string()),
                    (None, _) => (self.current_package.clone()?, raw),
                };
                Some(crate::model::witnesses::WitnessAttachment::returns_of(class, name))
            }
            // `__SUB__` is the callable it runs in — that symbol itself, so a
            // same-named sub elsewhere can never answer for it.
            Kind::Func0opCallExpression
                if node
                    .child(0)
                    .and_then(|t| t.utf8_text(self.source).ok())
                    .and_then(crate::model::conventions::CompileTimeToken::parse)
                    == Some(crate::model::conventions::CompileTimeToken::Sub) =>
            {
                self.enclosing_callable(node.start_position()).map(crate::model::witnesses::WitnessAttachment::Symbol)
            }
            _ => None,
        }
    }

    /// Resolve a bare `foo()` call to the package whose `sub foo` it
    /// refers to. Order mirrors Perl's name-lookup rule:
    ///
    ///   1. Explicit qualifier (`Foo::bar()` → `Foo`).
    ///   2. Enclosing package that declares `sub <name>` locally (so
    ///      `package Foo { sub bar {} bar(); }` resolves to `Foo`).
    ///   3. The latest `use` in the current package that names it
    ///      (`use Bler qw/hi/` → `Bler`) — Perl's later `use` shadows
    ///      an earlier one, and another package's `use` binds nothing here.
    ///
    /// Returns `None` when none of those pin a package. Downstream
    /// class/package-scoped queries treat `None` as no-match rather
    /// than falling back to name-only union.
    pub(super) fn resolve_call_package(&self, call_name: &str, at: Point) -> Option<String> {
        // (1) Qualified: `Foo::bar` → `Foo`.
        if let (Some(pkg), _) = crate::model::file_analysis::split_qualified(call_name, &crate::model::conventions::PERL_SPELLINGS) {
            return Some(pkg.to_string());
        }
        // (2) Enclosing package defines the sub locally.
        if let Some(ref pkg) = self.current_package {
            if !self.callables_declared(Some(pkg.as_str()), call_name).is_empty() {
                return Some(pkg.clone());
            }
        }
        // (3) The package's imports — a later `use` wins.
        let scope = self.import_scope_at(at);
        let (imp, sym) = self.imports.binding(scope, call_name)?;
        // A renaming import (`use Exp beta => { -as => 'rb' }`) binds a
        // LOCAL alias the module doesn't define under that name. The
        // alias belongs to the CONSUMING package — keying its calls
        // there keeps rename/references local (and off the exporter's
        // unrelated symbols, e.g. a stray `Exp::rb`). goto-def still
        // reaches `Exp::beta` via the import binding's remote name,
        // which `resolve_imported_function` reads independently.
        if sym.remote_name.is_some() {
            return Some(scope.package().to_string());
        }
        Some(imp.module_name.clone())
    }
}

impl<'a> Builder<'a> {
    /// The active topic-route DSL, when a plugin declared one whose
    /// gating module is in scope. Core knows no names — the plugin
    /// manifest carries the module, the verbs, and the scope function.
    pub(super) fn active_topic_dsl(&self) -> Option<&plugin::TopicRouteDsl> {
        self.topic_dsls.iter().find(|d| {
            self.package_uses
                .values()
                .any(|ms| ms.iter().any(|m| *m == d.module))
        })
    }

    /// Transitive parent walk within the current file. Depth-limited like
    /// `resolve_method_in_ancestors`. Returns parents in BFS order. Used
    /// for plugin trigger matching so a class that transitively extends
    /// `Mojo::EventEmitter` (via an intermediate base) still fires its
    /// plugins — matches Perl's own MRO behavior.
    pub(super) fn transitive_parents(&self, pkg: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut stack: Vec<String> = self.package_parents.get(pkg).cloned().unwrap_or_default();
        let mut depth = 0;
        while let Some(p) = stack.pop() {
            if depth > 20 { break; }
            if !seen.insert(p.clone()) { continue; }
            out.push(p.clone());
            if let Some(grandparents) = self.package_parents.get(&p) {
                for gp in grandparents {
                    stack.push(gp.clone());
                }
            }
            depth += 1;
        }
        out
    }
}

/// `value`, under `guess` only where the sub reads as a method, else
/// `otherwise` (`Question::ReadsAsMethod`).
pub(super) fn guessed(
    value: crate::model::witnesses::WitnessPayload,
    otherwise: Option<crate::model::witnesses::WitnessPayload>,
    guess: Option<&InvocantGuess>,
) -> crate::model::witnesses::WitnessPayload {
    match guess {
        None => value,
        Some(g) => crate::model::witnesses::WitnessPayload::Where {
            question: Box::new(crate::model::file_analysis::Question::ReadsAsMethod(Box::new(g.clone()))),
            then: Box::new(value),
            otherwise: otherwise.map(Box::new),
        },
    }
}
