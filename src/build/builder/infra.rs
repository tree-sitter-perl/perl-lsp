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
            self.scopes_around.forget_inside(n);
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
        self.scopes.edit(scope.0 as usize, |s| s.hints.push(crate::model::file_analysis::HintSwitch { at: span.end, hint, on }));
    }

    /// Whether a pattern at `node` runs the code its variables hold.
    pub(super) fn patterns_run_text_at(&self, node: Node) -> bool {
        use crate::model::file_analysis::{hint_in, LexicalHint};
        hint_in(&self.scopes, self.current_scope(), node.start_position(), LexicalHint::PatternsRunText)
    }

    pub(super) fn current_scope(&self) -> ScopeId {
        *self.scope_stack.last().expect("scope stack empty")
    }

    /// The scope a declaration written here lands in: a pass declares
    /// nothing of its own (`ScopeKind::Pass`).
    pub(super) fn declaring_scope(&self) -> ScopeId {
        let declares = |id: &&ScopeId| !matches!(self.scopes[id.0 as usize].kind, ScopeKind::Pass);
        *self.scope_stack.iter().rev().find(declares).expect("scope stack empty")
    }

    /// A `shift` or `pop` with no argument takes an end off `@_`, as the
    /// one that names it does (`record_list_edit`).
    pub(super) fn take_arg_end(&mut self, call: Node<'a>, end: i32) {
        use crate::model::file_analysis::WriteKey;
        if self.enclosing_sub_scope().is_none() {
            return;
        }
        let key = if end == 0 { WriteKey::Shift } else { WriteKey::Pop };
        self.record_named_edits(call, crate::model::conventions::ARGUMENT_ARRAY.to_string(), self.current_scope(), vec![(key, None)]);
    }

    /// `@_` as `scope` is entered, at `span`: `window` as the sub states it,
    /// and what a call passes past it (`ReturnExpr::Passed`, resolved only
    /// under a call). Every parameter binding reads `@_` positionally, so
    /// this one fact is each parameter's; what takes from `@_` or writes it
    /// is a write of the array like any other's.
    pub(super) fn push_arg_window(&mut self, scope: ScopeId, span: Span, window: Vec<StatedType>, guess: Option<InvocantSaid>) {
        use crate::model::witnesses::{Evidence, Extent, ReturnExpr, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        // The head the sub states, then whatever else a call passes: the
        // window's length is not known.
        let window_of = |head: &[StatedType]| StatedType::tuple_then(head.to_vec(), StatedType::unknown(), crate::model::file_analysis::ListForm::Values);
        let stated = window_of(&window);
        // Where the guess does not hold the window states no head.
        let otherwise = (!window.is_empty()).then(|| window_of(&[]).into());
        self.push_value_witness("@_".into(), scope, span.start, guessed(WitnessPayload::over_invocant(stated.clone()), otherwise, guess));
        // No caller passed what the sub states, so it is also an assumed
        // bound: a guard on `$_[0]` tests what a caller passed, never the
        // guess (docs/adr/declared-bounds.md §Assumed bounds).
        self.push_witness(Witness {
            attachment: WitnessAttachment::Variable { name: "@_".into(), scope },
            source: WitnessSource::Builder("assumed_invocant".into()),
            payload: guessed(
                WitnessPayload::Bound { ty: stated.into(), evidence: Evidence::Assumed, extent: Extent::Entry },
                (!window.is_empty()).then(|| WitnessPayload::Bound { ty: window_of(&[]).into(), evidence: Evidence::Assumed, extent: Extent::Entry }),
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
            payload: WitnessPayload::ReturnExpr(ReturnExpr::passed(if guess.is_some() { Vec::new() } else { window })),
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
        let mut known = self.run_before.borrow_mut();
        let mut climbed = Vec::new();
        let mut answer = None;
        let mut below: Option<crate::cst::SyntaxNode<'_, 'a>> = None;
        for n in self.syntax.climb_in_file(node) {
            let kind: Kind = n.kind_of();
            if crate::cst::is_callable_boundary(kind) {
                break;
            }
            if crate::cst::MODIFIER_KINDS.contains(&kind) {
                if let Some((stmt, head)) = crate::cst::modifier_runs_head_first(n.ts()) {
                    if below.is_some_and(|b| b.ts() == head) {
                        answer = Some(node_to_span(stmt));
                        break;
                    }
                }
            }
            if let Some(&past) = known.get(&n.id()) {
                answer = past;
                break;
            }
            climbed.push(n.id());
            below = Some(n);
        }
        known.extend(climbed.into_iter().map(|id| (id, answer)));
        answer
    }

    /// The statement a read of `node` is evaluated before, if any.
    pub(super) fn runs_before(&self, node: Node<'a>) -> Option<Span> {
        self.statement_run_before(self.syntax.lift(node)?)
    }

    /// The order fact a ref or deref site minted for `node` carries.
    pub(super) fn evaluated_before(&self, node: Node<'a>) -> Option<Box<Span>> {
        self.runs_before(node).map(Box::new)
    }

    /// As [`Self::evaluated_before`], for a site that holds only its span (a
    /// plugin's emission, a word of a string list): the span's node is the
    /// smallest one holding it.
    pub(super) fn evaluated_before_span(&self, span: Span) -> Option<Box<Span>> {
        self.statement_run_before(self.syntax.covering(span.start, span.end)?).map(Box::new)
    }

    /// Where a read of `node` asks.
    pub(super) fn read_point_of(&self, node: Node<'a>) -> crate::model::witnesses::ReadPoint {
        crate::model::witnesses::ReadPoint { at: node.start_position(), skips: self.runs_before(node) }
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

    /// The body of the sub `node` sits in, by the tree, so it holds after the
    /// walk has left it (`enclosing_sub_scope` is the walk's own).
    pub(super) fn sub_scope_of(&self, node: Node<'a>) -> Option<ScopeId> {
        crate::model::file_analysis::callable_reach(&self.scopes, self.scope_of(node))
            .last()
            .filter(|id| matches!(self.scopes[id.0 as usize].kind, ScopeKind::Sub { .. } | ScopeKind::Method { .. }))
    }

    /// The scope a reader holding only a point is in: the smallest node
    /// holding the point, then [`Self::scope_of`]'s climb.
    pub(super) fn scope_at_point(&self, point: Point) -> ScopeId {
        self.syntax.covering(point, point).map_or(ScopeId(0), |n| self.scope_up_from(n))
    }

    fn scope_up_from(&self, node: crate::cst::SyntaxNode<'_, 'a>) -> ScopeId {
        self.scopes_around.from(node, |_| false, |n, above| {
            let opened = Some(self.scope_opened[n.id().index()]).filter(|&s| s != u32::MAX).map(ScopeId);
            // An injected parse's root sits in the scope of the node it
            // stands in for.
            let hosted = || self.syntax.climb_in_file(n).nth(1).map(|host| self.scope_up_from(host));
            opened.or(above).or_else(hosted).unwrap_or(ScopeId(0))
        })
    }

    // ---- Symbol/Ref creation ----

    pub(super) fn add_symbol(&mut self, name: String, kind: SymKind, span: Span, selection_span: Span, detail: SymbolDetail) -> SymbolId {
        self.add_symbol_ns(name, kind, span, selection_span, detail, Namespace::Language)
    }

    /// The callable whose body holds `at`, a named sub or an anonymous one.
    pub(super) fn enclosing_callable(&self, at: Point) -> Option<SymbolId> {
        crate::model::file_analysis::owning_callable(&self.scopes, Some(self.scope_at_point(at)))
    }

    /// Push the body scope of callable `owner`, recording the pairing both
    /// ways (`Scope::owner`, `owner_scope`).
    pub(super) fn push_callable_scope(&mut self, kind: ScopeKind, decl: Node<'a>, owner: SymbolId) -> ScopeId {
        let id = self.push_scope(kind, decl, None);
        self.scopes.edit(id.0 as usize, |s| s.owner = Some(owner));
        self.owner_scope.insert(owner, (id, decl));
        id
    }

    /// Record that `a` and `b` were minted from one declaration token
    /// (`Symbol::declared_with`), each way.
    pub(super) fn pair_co_declared(&mut self, a: SymbolId, b: SymbolId) {
        self.symbols.edit(a, |s| *s.declared_with = Some(b));
        self.symbols.edit(b, |s| *s.declared_with = Some(a));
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

    /// When the declaration written at `span` installs its callable, as
    /// `SymbolTable::settle_declarations` orders a name's declarations: a
    /// `sub`, a `use` line, a field and what a `BEGIN` block does install
    /// theirs as the file is compiled, every other statement as it runs.
    pub(super) fn installed_when(&self, span: Span) -> crate::model::file_analysis::SymbolFlags {
        use crate::model::file_analysis::SymbolFlags;
        let Some(at) = self.syntax.covering(span.start, span.end) else { return SymbolFlags::empty() };
        let mut when = SymbolFlags::empty();
        let compiled = std::iter::successors(Some(at), |n| n.up())
            .take_while(|n| n.id() == at.id() || !crate::cst::is_callable_boundary(n.kind_of()))
            .find_map(|n| match n.kind_of() {
                // The subs an ERROR holds are read off its text.
                Kind::SubroutineDeclarationStatement | Kind::MethodDeclarationStatement | Kind::UseStatement | Kind::Error => Some(None),
                Kind::PhaserStatement if n.ts().child(0).is_some_and(|word| word.utf8_text(self.source) == Ok("BEGIN")) => Some(Some(n)),
                _ => None,
            });
        match compiled {
            Some(None) => return when,
            Some(Some(_)) => {}
            None => when |= SymbolFlags::INSTALLED_AT_RUN_TIME,
        }
        when.set(SymbolFlags::ON_SOME_PATHS, !super::control::always_runs(self.syntax, self.control_roles(), at.ts()));
        when
    }

    /// What `package::name` holds as `node` is run (`NameHistory::held_at`),
    /// once the file's declarations are settled.
    pub(super) fn held_by(&self, name: &str, package: &str, node: Node<'a>) -> HeldBy {
        use crate::model::file_analysis::{NameHolds, SymbolFlags};
        let last = || self.symbols.qualified_callables(name, package).next().map_or(HeldBy::Elsewhere, |s| HeldBy::Sub(s.id));
        if self.name_histories.is_empty() {
            return last();
        }
        let Some(history) = self.name_histories.get(&(package.to_string(), name.to_string())) else { return last() };
        if self.sub_scope_of(node).is_some() {
            return last();
        }
        // A phaser other than `BEGIN` runs when the file is all read.
        let phaser = std::iter::successors(self.syntax.lift(node), |n| n.up())
            .find(|n| n.kind_of::<Kind>() == Kind::PhaserStatement)
            .and_then(|n| n.ts().child(0)?.utf8_text(self.source).ok());
        if phaser.is_some_and(|word| word != "BEGIN") {
            return last();
        }
        let compiling = !self.installed_when(node_to_span(node)).contains(SymbolFlags::INSTALLED_AT_RUN_TIME);
        match history.held_at(node.start_position(), compiling) {
            NameHolds::Last => last(),
            NameHolds::Then(sub) => HeldBy::Sub(sub),
            NameHolds::AnyOf => HeldBy::Unknown,
            // `\&x` above `sub x {…}` is that sub, which fills in what was
            // taken. A glob replaces whatever another file put there.
            NameHolds::Before(first) if self.glob_installs.contains(&first) => HeldBy::Elsewhere,
            NameHolds::Before(first) => HeldBy::Sub(first),
        }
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
        let scope = self.declaring_scope();
        self.add_symbol_in_scope(scope, name, kind, span, selection_span, detail, namespace, package)
    }

    /// Mint the bodiless declarations as symbols: all the Perl text an XS or
    /// AUTOLOADed sub has. Run past every pass that asks what this file
    /// defines, because a declaration defines nothing: a call it stood for
    /// would never be asked of the file that has the body.
    pub(super) fn mint_forward_declarations(&mut self) {
        if self.forward_declarations.is_empty() {
            return;
        }
        for d in std::mem::take(&mut self.forward_declarations) {
            let id = self.add_symbol_in_scope(d.scope, d.name, d.kind, d.span, d.selection, d.detail, Namespace::Language, d.package);
            self.symbols.edit(id, |s| *s.flags |= crate::model::file_analysis::SymbolFlags::BODILESS);
        }
        self.symbols.settle_declarations(&self.scopes);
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
        // Perl says "this constructs", "this is internal", "the runtime
        // calls this" and "this is called on the class" with names and
        // nothing else, so the conventions are read here, at the mint, and
        // consumers ask the flags.
        let mut flags = crate::model::conventions::sub_flags(kind, &name, &detail);
        if self.declarations_settled && matches!(kind, SymKind::Sub | SymKind::Method) {
            flags |= self.installed_when(span);
        }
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
        }, &self.scopes);
        id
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
        self.namespace_ranges.at(point).map(|r| r.namespace.as_str())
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

    /// The value holding the callable whose return edge is `edge`. A sub of
    /// this file is named with the file, since any other can read the value.
    pub(super) fn holding(&self, edge: Option<crate::model::witnesses::WitnessAttachment>) -> StatedType {
        use crate::model::witnesses::WitnessAttachment;
        StatedType::callable(edge.and_then(|edge| match edge {
            WitnessAttachment::Symbol(sid) => self.bag.held_sub(sid),
            edge => Some(edge),
        }))
    }

    /// The `(package, name)` the sub reference `\&name` takes.
    pub(super) fn taken_sub(&self, node: Node<'a>) -> Option<(String, String)> {
        let raw = self.extract_names_from_refgen(node).into_iter().next()?;
        Some(match crate::model::file_analysis::split_qualified(&raw, &crate::model::conventions::PERL_SPELLINGS) {
            (Some(c), n) => (c.to_string(), n.to_string()),
            (None, _) => (self.current_package.clone()?, raw),
        })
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
            _ if crate::cst::is_anonymous_callable(node) => {
                // The only caller (`expr_payload`) mints the symbol first.
                self.anon_sub_symbols
                    .get(&self.syntax.lift(node)?.id())
                    .map(|sym_id| crate::model::witnesses::WitnessAttachment::Symbol(*sym_id))
            }
            Kind::RefgenExpression => {
                let (class, name) = self.taken_subs.get(&node.id()).cloned().or_else(|| self.taken_sub(node))?;
                let member = || Some(crate::model::witnesses::WitnessAttachment::returns_of(class.clone(), name.clone()));
                if !self.declarations_settled {
                    return member();
                }
                let answers = self.symbols.qualified_callables(&name, &class).next().map(|s| s.id);
                match self.held_by(&name, &class, node) {
                    HeldBy::Sub(sub) if Some(sub) != answers => Some(crate::model::witnesses::WitnessAttachment::Symbol(sub)),
                    // TODO(replaced-elsewhere): what another file gave the
                    // name before this one replaced it. Rule: the name as
                    // every file but this one declares it. Until then the
                    // sub is unknown, never its own replacement.
                    HeldBy::Elsewhere if answers.is_some() => None,
                    HeldBy::Unknown => None,
                    HeldBy::Sub(_) | HeldBy::Elsewhere => member(),
                }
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

/// A `sub NAME;` / `method NAME;` the walk passed: the symbol it states.
pub(super) struct ForwardDeclaration {
    pub scope: ScopeId,
    pub name: String,
    pub kind: SymKind,
    pub span: Span,
    pub selection: Span,
    pub detail: SymbolDetail,
    pub package: Option<String>,
}

/// `value`, under `guess` only where the sub reads as a method, else
/// `otherwise` (`Question::ReadsAsMethod`).
pub(super) fn guessed(
    value: crate::model::witnesses::WitnessPayload,
    otherwise: Option<crate::model::witnesses::WitnessPayload>,
    guess: Option<InvocantSaid>,
) -> crate::model::witnesses::WitnessPayload {
    match guess {
        None => value,
        Some(said) => crate::model::witnesses::WitnessPayload::Where {
            question: Box::new(crate::model::file_analysis::Question::ReadsAsMethod(said)),
            then: Box::new(value),
            otherwise: otherwise.map(Box::new),
        },
    }
}
