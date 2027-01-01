//! Declaration visitors: the `visit_node` dispatcher, ERROR recovery,
//! packages/classes/subs, parameter extraction, variable decls and loops.

use crate::model::file_analysis::{Invocant, SymbolFlags, Verdict};
use crate::model::conventions::{UNNAMED_PARAM, UNNAMED_REST_PARAM};
use super::demand::Way;
use super::*;

/// The most places a body's own unpacking lays out: an index is whatever
/// the source writes (`$_[1000000]`).
pub(super) const MAX_UNPACKED_PLACES: usize = 256;

/// Put the parameter `name` at `place` among `params`. The places before it
/// that nothing names hold a nameless one, as a signature writes them
/// (`sub f ($, $x)`); a place already named keeps its first name.
fn place_param(params: &mut Vec<ParamInfo>, place: usize, name: String, default: Option<String>, pass: ParamPass, binding_site: Option<Point>) {
    if place >= MAX_UNPACKED_PLACES {
        return;
    }
    let nameless = || ParamInfo {
        name: UNNAMED_PARAM.into(),
        default: None,
        pass: ParamPass::Positional,
        key: None,
        invocant: Invocant::No,
        binding_site: None,
    };
    if params.len() <= place {
        params.resize_with(place + 1, nameless);
    }
    if params[place].name == UNNAMED_PARAM {
        params[place] = ParamInfo { name, default, pass, key: None, invocant: Invocant::No, binding_site };
    }
}

/// What the left side of a body's unpacking assigns.
struct Unpacked {
    /// It is a list, so the right side is read as one.
    list: bool,
    places: Vec<UnpackedTarget>,
}

/// One target of an unpack: a parameter, as a signature would write it.
struct UnpackedTarget {
    name: String,
    pass: ParamPass,
    /// The variable's own token; `None` where the argument goes to none.
    binding_site: Option<Point>,
}

impl<'a> Builder<'a> {
    // ---- Main visitor ----

    pub(super) fn visit_node(&mut self, node: Node<'a>) {
        self.observe_deref(node);
        if let Some(end) = crate::cst::bare_list_end_taken(node, self.source) {
            self.take_arg_end(node, end);
        }
        if super::eval_text::runs_text(&self.syntax, node, self.source, || self.patterns_run_text_at(node)) {
            self.record_run_text_writes(node);
        } else if node.is(Kind::SubstitutionRegexp) {
            self.record_replacement_writes(node);
        }
        match node.kind_of() {
            Kind::PackageStatement => self.visit_package(node),
            Kind::ClassStatement => self.visit_class(node),
            Kind::SubroutineDeclarationStatement => self.visit_sub(node, false),
            _ if crate::cst::is_anonymous_callable(node) => self.visit_anonymous_sub(node),
            Kind::MethodDeclarationStatement => self.visit_sub(node, true),
            Kind::VariableDeclaration => self.visit_variable_decl(node),
            Kind::ForStatement => self.visit_for(node),
            Kind::PostfixForExpression => self.visit_postfix_for(node),
            Kind::UseStatement => self.visit_use(node),
            Kind::UseVersionStatement => {
                if let Some(version) = node.field(Field::Version).and_then(|v| v.utf8_text(self.source).ok()) {
                    if crate::model::conventions::version_enables_strict(version) {
                        self.switch_hint(node_to_span(node), crate::model::file_analysis::LexicalHint::RequireDeclaration, true);
                    }
                }
            }
            Kind::RequireExpression => self.visit_require(node),
            // `undef %$r` empties what `$r` holds.
            Kind::UndefExpression => {
                if let Some(target) = node.elements().next().filter(|t| crate::cst::whole_referent(*t).is_some()) {
                    self.record_referent_write(node, target, super::visit_calls::Assigned::Nothing, self.current_scope());
                }
                self.queue_children(node);
            }
            Kind::AssignmentExpression => {
                let at = self.walk_tick();
                self.visit_assignment(node, at)
            }

            // A bare `{ ... }` statement is its own block node in this
            // grammar (no separate `block` child), so the `block` arm below
            // never sees it. It is both a package boundary (`{ package
            // Inner; }` must not leak Inner past the close) and a lexical
            // scope (a `my` inside must not shadow past the close).
            Kind::BlockStatement => {
                self.add_fold_range(node);
                self.push_scope(ScopeKind::Block, node, None);
                self.walk_block_package_scoped_then(node, |b| { b.pop_scope(); });
            }

            // `catch ($e) { … }` declares `$e` in its block: the binding is
            // read where the block's scope opens, so the parenthesised name
            // is declared there rather than visited as a use.
            Kind::TryStatement => {
                let caught = node.field(Field::CatchExpr);
                let mut steps: Vec<Box<dyn FnOnce(&mut Builder<'a>) + 'a>> = Vec::new();
                for i in 0..node.child_count() {
                    if let Some(child) = node.child(i).filter(|c| Some(*c) != caught) {
                        steps.push(Box::new(move |b| b.queue_node(child)));
                    }
                }
                self.queue_sequence(steps);
            }

            // Blocks create scopes (but only standalone blocks, not sub/class/for bodies)
            Kind::Block => {
                // Only create a Block scope if parent isn't already a scope-creator.
                let parent = self.syntax.parent(node);
                let parent_kind = parent.map(|p| p.kind_of::<Kind>());
                // A loop's scope over two blocks is neither block's own.
                let shares_loop = parent.is_some_and(|p| p.is(Kind::ForStatement) && p.field(Field::Continue).is_some());
                if shares_loop || !parent_kind.is_some_and(crate::cst::is_callable_boundary) && !matches!(parent_kind, Some(
                    Kind::ClassStatement | Kind::ForStatement |
                    Kind::Varname // block-deref: @{expr}, %{expr}, &{expr}
                )) {
                    self.add_fold_range(node);
                    self.push_scope(ScopeKind::Block, node, None);
                    self.bind_callback_topics(node);
                    self.declare_caught(node);
                    self.walk_block_package_scoped_then(node, move |b| {
                        b.keep_passed_element(node);
                        b.pop_scope();
                    });
                    return;
                }
                self.add_fold_range(node);
                self.queue_children(node);
            }

            // Flow-sensitive narrowing: a guard refines each arm it decides
            // (a block, a modified statement, a ternary branch, a logical
            // operator's right side); a statement-level exit guard refines
            // the rest of the block.
            Kind::ConditionalStatement => {
                self.narrow_after_children(node, Builder::narrow_block_guard);
            }
            Kind::PostfixConditionalExpression | Kind::PostfixLoopExpression => {
                self.narrow_after_children(node, Builder::narrow_postfix);
            }
            Kind::LoopStatement | Kind::CstyleForStatement => {
                self.narrow_after_children(node, Builder::narrow_loop);
            }
            Kind::LowprecLogicalExpression => {
                self.narrow_after_children(node, |b, node| {
                    b.narrow_logical_rhs(node);
                    b.record_logical_exit_guard(node);
                });
            }
            Kind::MapGrepExpression | Kind::SortExpression => {
                let names: &'static [&'static str] = match node.kind_of() {
                    Kind::MapGrepExpression => &[crate::model::conventions::TOPIC_VARIABLE],
                    _ => &crate::model::conventions::SORT_OPERANDS,
                };
                let Some(pass) = node.field(Field::Callback) else { return self.queue_children(node) };
                self.topic_rebinds.push((node, pass.start_position(), names));
                let list = node.field(Field::List).filter(|_| node.is(Kind::MapGrepExpression));
                if let Some(list) = list {
                    self.element_aliases.push(super::aliases::ElementAlias { name: crate::model::conventions::TOPIC_VARIABLE.to_string(), list, region: pass });
                }
                match list.filter(|_| !pass.is(Kind::Block)) {
                    Some(list) => self.queue_pass(node, pass, move |b| {
                        b.bind_element(crate::model::conventions::TOPIC_VARIABLE, list, pass.start_position());
                        if let Some(value) = crate::cst::map_pass_value(node) {
                            b.emit_expr_witness(value);
                        }
                    }),
                    None => self.queue_children(node),
                }
            }
            Kind::EvalExpression => {
                match crate::cst::do_file_path(node) {
                    Some(path) => self.record_file_load(path),
                    None => self.record_string_eval_declarations(node),
                }
                self.queue_children(node);
            }
            Kind::ConditionalExpression => {
                self.narrow_after_children(node, Builder::narrow_ternary);
            }

            // Variable references. The `scalar` keyword token of
            // `scalar @items` shares the kind but is anonymous.
            Kind::Scalar | Kind::Array | Kind::Hash if node.is_named() => self.visit_var_ref(node),
            Kind::ContainerVariable | Kind::SliceContainerVariable | Kind::KeyvalContainerVariable => {
                self.visit_container_ref(node);
            }
            // $#foo — scalar-shaped but resolves to the underlying @foo.
            // The sigil is `$#`; the varname child holds the bare name.
            Kind::Arraylen => self.visit_arraylen_ref(node),

            // Call expressions
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
                self.push_builtin_ends(node);
                self.narrow_assertion(node);
                self.visit_function_call(node);
                self.name_call_classes(node);
            }
            // A builtin called with no arguments and no parens (`die;`): the
            // word alone is the call. Inside a call it is the call's name,
            // which the call states for.
            Kind::Function if self.syntax.parent(node).is_none_or(|p| p.field(Field::Function) != Some(node)) => {
                self.push_builtin_ends(node);
                self.queue_children(node);
            }
            // Built-in calls: abs($x), length($s), time(), etc.
            Kind::Func1opCallExpression | Kind::Func0opCallExpression => {
                self.push_builtin_ends(node);
                if let Some(edit) = crate::cst::callee_word(node, self.source).and_then(crate::model::builtins::list_end_edit) {
                    self.visit_array_edit_call(node, edit);
                }
                self.guard_asked_sub(node);
                self.visit_func1op(node);
            }
            Kind::MethodCallExpression => {
                self.narrow_assertion(node);
                self.visit_method_call(node);
                self.name_call_classes(node);
            }

            // Code-ref capture: `\&handler` or `\&Pkg::handler`.
            // Emits a FunctionCall ref at the name span so goto-def /
            // references resolve to the sub definition. The `expr_payload`
            // path handles the CodeRef type witness; this arm adds the
            // navigation ref that `expr_payload` doesn't emit.
            Kind::RefgenExpression => self.visit_refgen(node),

            // Hash access
            Kind::HashElementExpression => self.visit_hash_element(node),
            Kind::SliceExpression | Kind::KeyvalExpression => {
                self.visit_hash_slice(node);
                self.record_slice_copy_out(node);
                self.queue_children(node);
            }

            Kind::ArrayElementExpression => {
                self.record_positional_element_write(node);
                // The direct `$arr[i]` indexes the named array; only a
                // subscript through a reference has a receiver.
                if let Some(base) = crate::cst::element_deref_base(node) {
                    self.record_arrow_deref(node, base, crate::model::file_analysis::DerefForm::ArrayIndex);
                }
                self.queue_children(node);
            }
            Kind::CoderefCallExpression => {
                if let Some(operand) = crate::cst::NodeExt::elements(&node).next() {
                    self.record_arrow_deref(node, operand, crate::model::file_analysis::DerefForm::Call);
                }
                self.queue_children(node);
            }
            // Symbolic code-deref: `&{ EXPR }` / `&{ EXPR }(...)`. The operand
            // (the EXPR inside the block) is a coderef. Narrow it, then visit
            // children so the inner scalar still gets its read ref.
            Kind::CodeDerefExpression => {
                self.queue_children(node);
            }

            // Binary operators → type constraints on variable operands
            Kind::BinaryExpression => {
                self.infer_binary_op_type(node);
                self.narrow_after_children(node, Builder::narrow_logical_rhs);
            }
            Kind::EqualityExpression | Kind::RelationalExpression => {
                self.infer_comparison_type(node);
                self.add_class_test_ref(node);
                match self.isa_operands(node) {
                    // The bare word after `isa` is a class's name, never a
                    // call or a constant, and the test has named it.
                    Some((object, class)) if class.is(Kind::Bareword) => self.queue_node(object),
                    _ => self.queue_children(node),
                }
            }

            // Unary operators
            Kind::PostincExpression | Kind::PreincExpression => {
                // $x++ / $x-- / ++$x / --$x → Numeric
                if let Some(operand) = node.named_child(0) {
                    self.observe(operand, node, ScalarUse::Numeric);
                }
                self.queue_children(node);
            }

            // Return expressions → record structural facts pre-visit
            // (scope, arity branch, body span); emit per-expression +
            // per-sub witnesses POST visit_children so the body's refs
            // are already allocated. `expr_payload` for method-call
            // bodies returns `Edge(Expression(refidx))`; finding
            // refidx requires the ref to exist, which requires the
            // walker to have visited the method-call expression.
            // `goto &f` is one: `f` runs in this sub's place.
            // `next` / `last` / `redo` / `goto LABEL`: control leaves to a
            // target the construct names, so evaluation never ends here.
            Kind::LoopexExpression | Kind::GotoExpression | Kind::ReturnExpression => {
                self.push_leave_effect(node);
                if crate::cst::handed_back(node).is_none() {
                    self.queue_children(node);
                    return;
                }
                // One that ends a block is a way out of that block's value
                // (`eval_payload`), none of the sub's.
                let scope = match self.returns_from(node) {
                    Some(super::control::ReturnsFrom::Block(_)) => None,
                    _ => self.enclosing_sub_scope(),
                };
                self.queue_children_then(node, move |b| {
                    if let Some(scope) = scope {
                        b.publish_return_arm_witnesses(node, scope);
                    }
                });
            }

            // Standalone bareword usage of a `use constant` name:
            // `my $n = MAX_RETRIES`, `foo(TIMEOUT)`, `$n > MAX_RETRIES`.
            // The def is a local parameterless Sub symbol; emit a FunctionCall
            // ref so goto-def reaches it and references lists the usage (rule
            // #7). Recognized by membership in `declared_constants`, never by
            // name pattern (rule #10). The call-name position (`MAX_RETRIES()`)
            // is already reffed by `visit_function_call`; skip it here so the
            // narrowest-span ref isn't duplicated.
            Kind::Bareword => self.visit_const_usage(node),

            // Hash construction
            Kind::AnonymousHashExpression => self.visit_anon_hash(node),

            // POD blocks: collect text for tail-POD post-pass
            Kind::Pod => {
                if let Ok(text) = node.utf8_text(self.source) {
                    self.pod_texts.push(text.to_string());
                }
            }

            // Descend so interpolated variables inside the pattern still get
            // refs. No semantic token is emitted for the literal itself — see
            // `FileAnalysis::semantic_tokens` (#63).
            Kind::QuotedRegexp | Kind::MatchRegexp => {
                self.queue_children(node);
            }
            Kind::RegexpContent => {
                for part in crate::cst::pattern_code(self.syntax, node, self.source).into_iter().rev() {
                    self.queue_node(part);
                }
            }
            // The grammar reads an `/e` replacement as an interpolated
            // string: its own children are the string view (`$h{k}` as a `$h`
            // scalar). The code is the replacement's own parse, walked in a
            // block scope of its own.
            Kind::SubstitutionRegexp => match crate::cst::eval_replacement(node, self.source) {
                Some(repl) => {
                    let code = self.syntax.injected_at(repl);
                    let mut steps: Vec<Box<dyn FnOnce(&mut Builder<'a>) + 'a>> = Vec::new();
                    for c in crate::cst::NodeExt::elements(&node) {
                        if c != repl {
                            steps.push(Box::new(move |b: &mut Builder<'a>| b.queue_node(c)));
                        } else if let Some(root) = code {
                            steps.push(Box::new(move |b: &mut Builder<'a>| {
                                b.push_scope(ScopeKind::Block, repl, None);
                                b.queue_children_then(root, |b| {
                                    b.pop_scope();
                                });
                            }));
                        }
                    }
                    self.queue_sequence(steps);
                }
                None => self.queue_children(node),
            },

            // Text the parser could not read is walked like any other: what
            // it holds is a symbol or a reference, so every pass after the
            // walk meets only nodes the walk has seen. Nothing in it is
            // reported as a mistake (`FileAnalysis::unreadable`,
            // `docs/adr/error-recovery.md`).
            Kind::Error => {
                // Token-stream bleed insurance: a mis-lexed string (`"${@}…"`,
                // an unterminated heredoc) swallows its closing delimiter and
                // dissolves every `sub`/`method` after it into stray tokens,
                // which no node carries. Those are recovered from the region's
                // source text, after its nodes. See docs/parser-shortcomings.md
                // (G7). KLUDGE: removable once upstream fixes G7.
                self.emit_unfinished_accesses(node);
                let steps: Vec<Box<dyn FnOnce(&mut Builder<'a>) + 'a>> = vec![
                    Box::new(move |b: &mut Builder<'a>| b.queue_children(node)),
                    Box::new(move |b: &mut Builder<'a>| b.recover_subs_from_error_text(node)),
                ];
                self.queue_sequence(steps);
            }

            _ => self.queue_children(node),
        }
    }

    /// The value of each expression in unreadable text with an arrow or a
    /// subscript opened on it (`f($x)->`, `$h{a}{`): the access it starts has
    /// no node of its own, and what is typed next reads that value.
    fn emit_unfinished_accesses(&mut self, error: Node<'a>) {
        let mut before: Option<Node<'a>> = None;
        for i in 0..error.child_count() {
            let Some(child) = error.child(i) else { continue };
            if child.is_extra() {
                continue;
            }
            let opens = match child.kind() {
                "->" => true,
                // `foo {` opens a block, not a subscript.
                "{" | "[" => before.is_some_and(|b| !b.is(Kind::Bareword)),
                _ => false,
            };
            if opens {
                if let Some(value) = before.take() {
                    self.emit_invocant_witness(value);
                }
            }
            before = child.is_named().then_some(child);
        }
    }

    /// Source-text fallback for declarations a token-stream bleed destroyed.
    /// Scans the ERROR node's raw bytes for statement-position `sub NAME` /
    /// `method NAME` and synthesizes minimal Sub/Method symbols for any not
    /// already captured (structurally, or on this row). Only declarations
    /// inside the ERROR span are considered — outside it tree-sitter parsed
    /// correctly and owns the symbol.
    ///
    /// KLUDGE (medium, re-evaluate) — this is a regex-ish raw-byte rescue for
    /// the `"${@}"` block-interp lexer bleed (docs/parser-shortcomings.md G7).
    /// It only recovers the declaration *skeleton* (params/return/POD are lost
    /// because the bodies are dissolved). It exists only because the bug
    /// dissolves subs entirely rather than leaving them as ERROR children, so
    /// the normal structural recovery can't see them. **Delete / re-evaluate
    /// once upstream tree-sitter-perl fixes the `"${@}"` lex** — at that point
    /// the subs parse normally and this byte-scan is dead weight (and a latent
    /// source of false-positive "sub" matches in pathological ERROR text).
    pub(super) fn recover_subs_from_error_text(&mut self, error_node: Node<'a>) {
        let start_row = error_node.start_position().row;
        let start_col = error_node.start_position().column;
        let text = match error_node.utf8_text(self.source) {
            Ok(t) => t,
            Err(_) => return,
        };
        let pkg_is_subclass = self.current_package
            .as_ref()
            .map_or(false, |p| self.package_parents.contains_key(p));

        for (line_off, line) in text.lines().enumerate() {
            let row = start_row + line_off;
            // The ERROR text's first line starts at the node's column; later
            // lines start at column 0. Offset the recovered spans so they map
            // back to true file columns.
            let col_base = if line_off == 0 { start_col } else { 0 };
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            let (kw_is_method, rest) = if let Some(r) = trimmed.strip_prefix("sub ") {
                (false, r)
            } else if let Some(r) = trimmed.strip_prefix("method ") {
                (true, r)
            } else {
                continue;
            };
            let name_pad = rest.len() - rest.trim_start().len();
            let rest = rest.trim_start();
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if name.is_empty() {
                continue;
            }
            // The next non-space char after the name must look like a
            // declaration: `{` (body), `(` (signature/prototype), `:`
            // (attribute), `;` (forward decl), or EOL. Filters bareword noise
            // like `$x->sub foo` that is not a real declaration.
            let after = rest[name.len()..].trim_start();
            let looks_decl = after.is_empty()
                || after.starts_with('{')
                || after.starts_with('(')
                || after.starts_with(':')
                || after.starts_with(';');
            if !looks_decl {
                continue;
            }

            // Dedup: skip if a Sub/Method symbol already lands on this row
            // (recovered structurally above, or by an overlapping ERROR).
            if self.symbols.declared_on(row).any(|s| matches!(s.kind, SymKind::Sub | SymKind::Method)) {
                continue;
            }

            let kw_len = if kw_is_method { "method ".len() } else { "sub ".len() };
            let name_col = col_base + indent + kw_len + name_pad;
            let name_span = Span {
                start: Point { row, column: name_col },
                end: Point { row, column: name_col + name.len() },
            };
            // The bleed makes the true body extent unknowable; a single-line
            // declaration span is enough for goto-def / references / outline.
            let decl_span = Span {
                start: Point { row, column: col_base + indent },
                end: Point { row, column: col_base + line.len() },
            };
            let is_method = kw_is_method || pkg_is_subclass;
            self.add_symbol(
                name,
                if is_method { SymKind::Method } else { SymKind::Sub },
                decl_span,
                name_span,
                SymbolDetail::Sub {
                    params: Vec::new(),
                    is_method,
                    doc: None,
                    opaque_return: false,
                    is_constant: false,
                    lexical: false,
                    returns_own_keys: false,
                    installs: None,
                    prototype: None,
                },
            );
        }
    }

    /// Walk a `{ ... }` block's children, reverting package context at block
    /// close. `package Foo;` is file-scoped in Perl, but a `{ }` block is a
    /// hard boundary: `{ package Inner; }` must not leak Inner to the
    /// statements that follow. The block is a region of the namespace lane,
    /// so a statement-form package inside it ends at its close; the
    /// walk-time package name is restored on exit, and `work` runs after it:
    /// the block-scope arm closes its lexical scope there.
    pub(super) fn walk_block_package_scoped_then(
        &mut self,
        node: Node<'a>,
        work: impl FnOnce(&mut Builder<'a>) + 'a,
    ) {
        let saved_pkg = self.current_package.clone();
        self.package_regions.push(node.end_position());
        self.queue_children_then(node, move |b| {
            b.package_regions.pop();
            b.current_package = saved_pkg;
            work(b);
        });
    }

    // ---- Node visitors ----

    pub(super) fn visit_package(&mut self, node: Node<'a>) {
        let name = match node.field(Field::Name) {
            Some(n) => match n.utf8_text(self.source) {
                Ok(s) => s.to_string(),
                Err(_) => return,
            },
            None => return,
        };
        let name_node = node.field(Field::Name).unwrap();
        // Capture the pre-existing package BEFORE touching
        // current_package — the block form needs to restore to this
        // value after visiting children. The previous code took()
        // from current_package AFTER already mutating it, so
        // prev_package would hold the NEW value and the restore was
        // a no-op. That leaked `package Foo { ... }`'s name to
        // every statement that followed at the same file scope.
        let prev_package = self.current_package.clone();

        self.add_symbol(
            name.clone(),
            SymKind::Package,
            node_to_span(node),
            node_to_span(name_node),
            SymbolDetail::None,
        );

        let has_block = (0..node.child_count())
            .any(|i| node.child(i).map_or(false, |c| c.is(Kind::Block)));
        if has_block {
            // `package Foo { ... }` — record the block as a package
            // range and set current_package for the walk, then
            // restore. The block doesn't push a lexical scope on its
            // own (children will, e.g. via subs/methods inside).
            self.add_fold_range(node);
            self.push_block_package_range(name.clone(), node_to_span(node));
            self.current_package = Some(name);
            self.queue_children_then(node, move |b| b.current_package = prev_package);
        } else {
            // `package Foo;` — package context flows to the next
            // sibling `package X;` / `class X;` or end of file.
            // `namespace_ranges` carries that for `package_at`; the
            // walk-time `current_package` drives synthesised
            // sub/method packages. No lexical scope is pushed —
            // `package Foo;` is not a lexical boundary in Perl.
            self.current_package = Some(name.clone());
            self.open_statement_package_range(name, node.start_position());
        }
    }

    pub(super) fn visit_class(&mut self, node: Node<'a>) {
        let name_node = match node.field(Field::Name) {
            Some(n) => n,
            None => return,
        };
        let name = match name_node.utf8_text(self.source) {
            Ok(s) => s.to_string(),
            Err(_) => return,
        };

        // Parse :isa and :does
        let mut parent = None;
        let mut roles = Vec::new();
        if let Some(attrlist) = node.field(Field::Attributes) {
            for i in 0..attrlist.named_child_count() {
                if let Some(attr) = attrlist.named_child(i) {
                    if attr.is(Kind::Attribute) {
                        let attr_name = attr.field(Field::Name)
                            .and_then(|n| n.utf8_text(self.source).ok());
                        let attr_value = attr.field(Field::Value)
                            .and_then(|n| n.utf8_text(self.source).ok());
                        match (attr_name, attr_value) {
                            (Some("isa"), Some(val)) => parent = Some(val.to_string()),
                            (Some("does"), Some(val)) => roles.push(val.to_string()),
                            _ => {}
                        }
                    }
                }
            }
        }

        // Collect fields from the block for the Class detail
        let mut field_details = Vec::new();
        for i in 0..node.child_count() {
            if let Some(child) = node.child(i) {
                if child.is(Kind::Block) {
                    self.collect_field_details(child, &mut field_details);
                }
            }
        }

        // Write to package_parents for unified inheritance resolution
        if let Some(ref p) = parent {
            self.package_parents.push(name.clone(), p.clone());
        }
        // Roles via :does(Role) are also parents for method resolution
        if !roles.is_empty() {
            self.package_parents.extend(name.clone(), roles.iter().cloned());
        }

        self.add_symbol(
            name.clone(),
            SymKind::Class,
            node_to_span(node),
            node_to_span(name_node),
            SymbolDetail::Class {
                parent,
                roles,
                fields: field_details,
            },
        );

        let has_block = node.field(Field::Body).is_some()
            || (0..node.child_count()).any(|i| node.child(i).map_or(false, |c| c.is(Kind::Block)));

        if has_block {
            // Block class: push/pop scope, restore package after block
            self.add_fold_range(node);
            let prev_package = self.current_package.take();
            self.push_block_package_range(name.clone(), node_to_span(node));
            self.current_package = Some(name.clone());
            self.push_scope(ScopeKind::Class { name: name.clone() }, node, Some(name));
            self.queue_children_then(node, move |b| {
                b.pop_scope();
                b.current_package = prev_package;
            });
        } else {
            // Flat `class Foo;` — same semantics as non-block
            // `package Foo;`: package context flows in
            // `namespace_ranges`; no lexical scope is pushed. The
            // Class SYMBOL was already emitted above.
            self.current_package = Some(name.clone());
            self.open_statement_package_range(name, node.start_position());
        }
    }

    pub(super) fn collect_field_details(&self, block: Node<'a>, out: &mut Vec<FieldDetail>) {
        for i in 0..block.child_count() {
            if let Some(child) = block.child(i) {
                if child.is(Kind::ExpressionStatement) {
                    if let Some(fd) = self.try_parse_field_detail(child) {
                        out.push(fd);
                    }
                }
            }
        }
    }

    pub(super) fn try_parse_field_detail(&self, expr_stmt: Node<'a>) -> Option<FieldDetail> {
        for i in 0..expr_stmt.named_child_count() {
            let child = expr_stmt.named_child(i)?;
            let var_decl = if child.is(Kind::VariableDeclaration) {
                child
            } else if child.is(Kind::AssignmentExpression) {
                child.field(Field::Left).filter(|n| n.is(Kind::VariableDeclaration))?
            } else {
                continue;
            };

            let keyword = self.get_decl_keyword(var_decl)?;
            if keyword != "field" {
                return None;
            }

            let var_node = var_decl.field(Field::Variable)?;
            let full_name = var_node.utf8_text(self.source).ok()?;
            let sigil = full_name.chars().next()?;

            let mut attributes = Vec::new();
            if let Some(attrlist) = var_decl.field(Field::Attributes) {
                for j in 0..attrlist.named_child_count() {
                    if let Some(attr) = attrlist.named_child(j) {
                        if attr.is(Kind::Attribute) {
                            if let Some(name_node) = attr.field(Field::Name) {
                                if let Ok(attr_name) = name_node.utf8_text(self.source) {
                                    attributes.push(attr_name.to_string());
                                }
                            }
                        }
                    }
                }
            }

            return Some(FieldDetail {
                name: full_name.to_string(),
                sigil,
                attributes,
            });
        }
        None
    }

    pub(super) fn visit_sub(&mut self, node: Node<'a>, is_method: bool) {
        let name_node = match node.field(Field::Name) {
            Some(n) => n,
            None => { self.queue_children(node); return; }
        };
        let spelled = match name_node.utf8_text(self.source) {
            Ok(s) => s,
            Err(_) => { self.queue_children(node); return; }
        };
        // `sub Foo::bar {}` declares `bar` in `Foo`, whatever package is in
        // force; the body still runs in the package in force (its
        // `__PACKAGE__`, `SUPER::`, unqualified names). The selection is the
        // leaf, so a rename keeps the qualifier.
        let (qualifier, leaf) = crate::model::conventions::split_qualified(spelled, &crate::model::conventions::PERL_SPELLINGS);
        let package = match qualifier {
            Some(q) => Some(crate::model::conventions::PERL_SPELLINGS.qualifier_package(q).to_string()),
            None => self.current_package.clone(),
        };
        let name = leaf.to_string();
        let selection = crate::cst::fq_tail_span(name_node, spelled);
        let prototype = super::prototypes::stated_prototype(node, self.source).map(Box::from);

        // Nothing of a bodiless declaration runs, so it opens no scope.
        if node.field(Field::Body).is_none() {
            let params = self.extract_params(node);
            let doc = self.extract_preceding_doc(node, &name);
            let lexical = node.field(Field::Lexical).is_some();
            self.forward_declarations.push(ForwardDeclaration {
                scope: self.current_scope(),
                name,
                kind: if is_method { SymKind::Method } else { SymKind::Sub },
                span: node_to_span(node),
                selection,
                detail: SymbolDetail::Sub { params, is_method, doc, opaque_return: false, is_constant: false, lexical, returns_own_keys: false, installs: None, prototype },
                package,
            });
            return;
        }

        // Whether a named sub's first parameter is its invocant is a guess,
        // settled post-walk (`guess_invocants`) with what the file says of it
        // (a name that says invocant, a class package, a plain call) and asked
        // of its body where it is read. A plugin's invocant markers
        // (`as_invocant_params`) arrive stated through EmittedParam →
        // ParamInfo.
        let params = self.extract_params(node);
        let name_says_invocant = params.first().is_some_and(|p| crate::model::conventions::is_conventional_invocant_name(&p.name));

        // Extract preceding POD/comment documentation
        let doc = self.extract_preceding_doc(node, &name);

        // `my sub helper { … }` — the grammar's `lexical` field marks a
        // block-scoped sub: real in-file structure (document symbols
        // keep it) but not a workspace-addressable entity (workspace
        // search drops it).
        let lexical = node.field(Field::Lexical).is_some();
        let sub_id = self.add_symbol_in_package(
            name.clone(),
            if is_method { SymKind::Method } else { SymKind::Sub },
            node_to_span(node),
            selection,
            SymbolDetail::Sub { params: params.clone(), is_method, doc, opaque_return: false, is_constant: false, lexical, returns_own_keys: false, installs: None, prototype },
            Namespace::Language,
            package.clone(),
        );

        // Exporter::Extensible method-attribute export form: `sub foo :Export`.
        // The sub's name is the export; recognizing the attribute is builder
        // parsing of framework syntax. The attribute can appear before the
        // package's `use Exporter::Extensible` is seen in source order, so we
        // don't gate on package_uses here — `:Export` is unambiguous enough.
        self.detect_export_attribute(node, &name);

        // Importer's advertise hook: a module implements `IMPORTER_MENU` to
        // tell `Importer` (and Exporter::Tiny) its export list. Best-effort:
        // pull the `export` / `export_ok` keys' name arrays from the return
        // list when statically present. `export_anon` (name → coderef) and
        // any computed menu are unmodeled (runtime).
        if name == "IMPORTER_MENU" {
            self.detect_importer_menu(node);
        }

        // Push sub scope
        let scope_kind = if is_method {
            ScopeKind::Method { name: name.clone() }
        } else {
            ScopeKind::Sub { name: name.clone() }
        };
        self.push_callable_scope(scope_kind, node, sub_id);

        // Record signature params as Variable symbols in the sub scope
        self.record_signature_params(node, &params, Some(HashKeyOwner::named_input(package.clone(), &name)));

        // `method` supplies its invocant; any other sub's first argument is
        // one only when the sub is called as a method, which is guessed
        // post-walk and decided where it is read (`guess_invocants`).
        if is_method {
            self.hold_supplied_receiver(&params, node, name_node, package);
        } else if let Some(package) = package {
            self.method_or_helper_subs.push(MethodOrHelperSub {
                sub_id,
                scope: self.current_scope(),
                span: node_to_span(node),
                package,
                named_invocant: name_says_invocant,
            });
        }

        // Role-contract param typing: a plugin `param_types()` rule may type
        // a named param (e.g. `$app` in a `GenericCo::Upgrade::OneTime` doer's
        // `run_upgrade`). Same mechanism as `detect_first_param_type`.
        self.apply_param_type_manifest(&name, &params, node);

        // Visit children (body, etc.)
        self.queue_children_then(node, move |b| {
            b.record_sub_tail(node);
            b.pop_scope();
        });
    }

    /// Walk an `anonymous_subroutine_expression` (a `sub { ... }`
    /// arg literal). Ensures a Symbol of kind `Sub` exists with the
    /// conventional name `(anon)` so whatever reads returns
    /// (`Builder::return_arms`, plugin-priority writeback) finds the
    /// sub uniformly with named subs — no special-case for "this
    /// is an anonymous body." The Symbol's `span` matches the scope's
    /// span exactly so `find_sub_symbol_for_scope` resolves by
    /// containment, and `coderef_return_edge_for` can stash a
    /// `Symbol(sym_id)` edge, which `holding` puts in a value,
    /// on `\&foo`-equivalent invocations.
    ///
    /// Symbol creation goes through `ensure_anon_sub_symbol` which
    /// is idempotent — `expr_payload` may have already created the
    /// symbol when handling `my $cb = sub {...}` (the assignment's
    /// RHS extraction runs before the walker descends into the
    /// body), so visit-time creation must be a no-op in that case.
    /// Multiple anon subs all share the name `(anon)`; uniqueness
    /// is by SymbolId, not name. Cross-file lookup by name is
    /// suppressed by the `(` prefix (Perl identifiers can't start
    /// with a paren), so a workspace search for `(anon)` won't
    /// surface them.
    pub(super) fn visit_anonymous_sub(&mut self, node: Node<'a>) {
        let params = self.extract_params(node);
        let sub_id = self.ensure_anon_sub_symbol(node, &params);
        self.push_callable_scope(ScopeKind::Sub { name: crate::model::conventions::ANONYMOUS_SUB.into() }, node, sub_id);
        let input = HashKeyOwner::AnonInput { callable: sub_id, slot: crate::model::file_analysis::InputSlot::Named };
        self.record_signature_params(node, &params, Some(input));
        if let Some(keyword) = crate::cst::supplies_receiver(node).then(|| node.child(0)).flatten() {
            self.hold_supplied_receiver(&params, node, keyword, self.current_package.clone());
        } else {
            self.detect_first_param_type(&params, node, self.current_package.clone());
        }
        self.queue_children_then(node, move |b| {
            b.record_sub_tail(node);
            b.pop_scope();
        });
    }

    /// Record the sub's fallthrough arms: Perl yields the value of the
    /// body's LAST statement, whatever kind it is. Read off the body at
    /// close rather than accumulated per expression statement, because a
    /// trailing `if`/loop/block is not an expression statement.
    ///
    /// A compound tail is read the way perl compiles it (`newCONDOP` in
    /// op.c): `if (C) {B} else {E}` is `C ? B : E`, `if (C) {B}` is `C && B`
    /// and `unless (C) {B}` is `C || B`, so each branch's own tail is an arm
    /// and a missing `else` adds the condition — falsy (an undef arm) behind
    /// `if`/`elsif`, its own value behind a lone `unless`. A trailing loop's
    /// value is unspecified (perlsub), so it is an undef arm. Anything else
    /// is an untyped value arm: still a way out, which keeps an early
    /// `return;` from reading as all-undef.
    ///
    /// Runs before the scope pops, so the enclosing sub scope is this sub's.
    pub(super) fn record_sub_tail(&mut self, sub: Node<'a>) {
        use crate::model::witnesses::tags::UndefArm;
        let Some(scope) = self.enclosing_sub_scope() else { return };
        let Some(last) = sub.field(Field::Body).and_then(crate::cst::last_element) else {
            return;
        };
        let mut arms = Vec::new();
        // A worklist, not recursion: `if` chains nest as deep as the source.
        let mut pending = vec![last];
        while let Some(stmt) = pending.pop() {
            match stmt.kind_of() {
                Kind::ExpressionStatement => {
                    let Some(expr) = crate::cst::nth_element(stmt, 0) else { continue };
                    // The arm's edge resolves through these witnesses.
                    self.emit_expr_witness(expr);
                    // A `return` already minted its own arm. A postfix
                    // `return undef if $x` is a `postfix_conditional_expression`,
                    // which is right: the sub can still fall past it.
                    if crate::cst::handed_back(expr).is_some() {
                        continue;
                    }
                    let runs = self.demands_at(expr);
                    for (way, demand) in self.ways_out(expr, runs) {
                        arms.push(match way {
                            Way::Undef(at, spelling) => TailArm::Undef(node_to_span(at), spelling, demand),
                            Way::Value(value) => {
                                self.emit_expr_witness(value);
                                TailArm::Value(node_to_span(value), demand)
                            }
                        });
                    }
                }
                Kind::ConditionalStatement => {
                    let chain = super::control::branch_chain(self.syntax, self.control_roles(), stmt);
                    let Some(last_arm) = chain.last().copied() else {
                        arms.push(TailArm::Value(node_to_span(stmt), self.arm_runs(stmt)));
                        continue;
                    };
                    if let Some(cond) = last_arm.cond {
                        let runs = self.arm_runs(cond);
                        let not_taken = ArmRuns { tested: self.tested_outcome(cond, !last_arm.enter).or(runs.tested), ..runs };
                        if chain.len() == 1 && !last_arm.enter {
                            self.emit_expr_witness(cond);
                            arms.push(TailArm::Value(node_to_span(cond), not_taken));
                        } else {
                            arms.push(TailArm::Undef(node_to_span(cond), UndefArm::Scalar, not_taken));
                        }
                    }
                    for arm in chain.iter().rev() {
                        self.push_block_tail(arm.block, &mut pending, &mut arms);
                    }
                }
                Kind::BlockStatement => self.push_block_tail(stmt, &mut pending, &mut arms),
                Kind::ForStatement | Kind::CstyleForStatement | Kind::LoopStatement => {
                    arms.push(TailArm::Undef(node_to_span(stmt), UndefArm::Scalar, self.arm_runs(stmt)))
                }
                _ => arms.push(TailArm::Value(node_to_span(stmt), self.arm_runs(stmt))),
            }
        }
        self.sub_tail.insert(scope, arms);
    }

    /// A block's tail joins the worklist; an empty block yields the empty list.
    fn push_block_tail(&self, block: Node<'a>, pending: &mut Vec<Node<'a>>, arms: &mut Vec<TailArm<'a>>) {
        match crate::cst::last_element(block) {
            Some(tail) => pending.push(tail),
            None => arms.push(TailArm::Undef(
                node_to_span(block),
                crate::model::witnesses::tags::UndefArm::EmptyList,
                self.arm_runs(block),
            )),
        }
    }

    /// Ensure an `(anon)` Symbol exists for the given anon-sub node
    /// and return its `SymbolId`. Called by both the rvalue-side
    /// `expr_payload` (so `my $cb = sub {...}`'s TC sees a
    /// `return_edge: HeldSub(_)` from the start) and `visit_anonymous_sub`
    /// (covers anon subs that aren't on the rhs of an assignment —
    /// `helper(name => sub {...})`, `Carp::confess(sub {...}->())`,
    /// etc.). Keyed by node, so re-entries for the same node
    /// return the existing id.
    pub(super) fn ensure_anon_sub_symbol(
        &mut self,
        node: Node<'a>,
        params: &[ParamInfo],
    ) -> SymbolId {
        let span = node_to_span(node);
        let key = self.syntax.lift(node).map(|n| n.id());
        if let Some(id) = key.and_then(|key| self.anon_sub_symbols.get(&key)) {
            return *id;
        }
        let sym_id = self.add_symbol(
            crate::model::conventions::ANONYMOUS_SUB.into(),
            SymKind::Sub,
            span,
            self.sub_keyword_span(node).unwrap_or(span),
            SymbolDetail::Sub {
                params: params.to_vec(),
                is_method: false,
                doc: None,
                opaque_return: false,
                is_constant: false,
                lexical: false,
                returns_own_keys: false,
                installs: None,
                prototype: None,
            },
        );
        // Not a nameable entity — resolvable, never listed.
        self.symbols.edit(sym_id, |s| s.presentation.hide_in_outline = true);
        self.symbols.edit(sym_id, |s| *s.flags |= crate::model::file_analysis::SymbolFlags::ANONYMOUS);
        if let Some(key) = key {
            self.anon_sub_symbols.insert(key, sym_id);
        }
        sym_id
    }

    /// Span of the `sub` keyword itself for an anon-sub node — the
    /// natural selection span (where goto-def / hover should land
    /// when targeting the value, not the body). Returns None if the
    /// keyword is missing (incomplete-source recovery wraps anon
    /// subs in ERROR nodes).
    pub(super) fn sub_keyword_span(&self, node: Node<'a>) -> Option<Span> {
        for i in 0..node.child_count() {
            if let Some(c) = node.child(i) {
                if matches!(c.kind(), "sub" | "method") {
                    return Some(node_to_span(c));
                }
            }
        }
        None
    }

    /// The parameters of the callable `sub_node` declares, each at the place
    /// of the value a call gives it. A `method`'s receiver is the first, which
    /// it holds in `$self` and does not write.
    pub(super) fn extract_params(&self, sub_node: Node<'a>) -> Vec<ParamInfo> {
        let mut params = self.written_params(sub_node);
        if crate::cst::supplies_receiver(sub_node) {
            params.insert(0, ParamInfo::supplied_receiver(crate::model::conventions::SUPPLIED_RECEIVER));
        }
        params
    }

    fn written_params(&self, sub_node: Node<'a>) -> Vec<ParamInfo> {
        // Try signature syntax first
        for i in 0..sub_node.child_count() {
            if let Some(sig) = sub_node.child(i) {
                if sig.is(Kind::Signature) {
                    return self.extract_signature_params(sig);
                }
            }
        }

        // Fallback: scan body for shift, @_, and $_[N] patterns
        if let Some(body) = sub_node.field(Field::Body) {
            // Each parameter sits at the place of the argument it binds, as a
            // call counts them: `pulled` are the ones already shifted off.
            let mut params: Vec<ParamInfo> = Vec::new();
            let mut pulled = 0;

            for stmt in crate::cst::NodeExt::elements(&body) {
                let expr = if stmt.is(Kind::ExpressionStatement) { crate::cst::nth_element(stmt, 0) } else { Some(stmt) };
                let assign = match expr.filter(|n| n.is(Kind::AssignmentExpression)) {
                    Some(a) => a,
                    // `shift;` takes an argument nothing names.
                    None if expr.is_some_and(|e| self.is_shift_call(e)) => {
                        pulled += 1;
                        continue;
                    }
                    // A statement that leaves `@_` alone consumes no argument,
                    // so the next `shift` still binds the same position.
                    None if !self.touches_args(stmt) => continue,
                    None => break,
                };

                if let Some(right) = assign.field(Field::Right) {
                    // Pattern: my (...) = @_, and the values that collect the
                    // rest into one binding (`my %a = (retries => 3, @_)`,
                    // `my $a = {@_}`).
                    let args = crate::cst::ungrouped(right);
                    let whole = args.is(Kind::Array) && crate::cst::names_arg_array(args, self.source);
                    let rest = crate::cst::collects_arg_rest(right, self.source);
                    let Some(left) = assign.field(Field::Left) else { continue };
                    let targets = self.unpacked_targets(left);
                    let one = !targets.list && matches!(targets.places.as_slice(), [t] if t.pass == ParamPass::Positional);
                    // `my $n = @_` counts the arguments and takes none.
                    if whole && one {
                        continue;
                    }
                    // A scalar takes a list's last element, never the rest.
                    let collects = match (rest, targets.places.as_slice()) {
                        (Some(crate::cst::ArgRest::Hash), [t]) => t.binding_site.is_some(),
                        (Some(crate::cst::ArgRest::List), [t]) => t.binding_site.is_some() && t.pass != ParamPass::Positional,
                        _ => false,
                    };
                    if whole || collects {
                        for (i, t) in targets.places.into_iter().enumerate() {
                            let pass = if matches!(rest, Some(crate::cst::ArgRest::Hash)) { ParamPass::RestNamed } else { t.pass };
                            place_param(&mut params, pulled + i, t.name, None, pass, t.binding_site);
                        }
                        return params;
                    }

                    // Pattern: my ($a, $b, ...) = (shift, shift, ...) — Mojo's
                    // `my ($self, $name) = (shift, shift)`. Each `shift` binds
                    // the next @_ element, so the LHS vars are positional params
                    // in order. Gate on every RHS element being a shift call so
                    // a real list value (`my ($a,$b) = foo()`) isn't misread.
                    let rhs_elems = assign
                        .field(Field::Right)
                        .and_then(|r| self.list_element_nodes(r));
                    let all_shifts = rhs_elems
                        .is_some_and(|elems| !elems.is_empty() && elems.iter().all(|c| self.is_shift_call(*c)));
                    if all_shifts && !targets.places.is_empty() {
                        for (i, t) in targets.places.into_iter().enumerate() {
                            place_param(&mut params, pulled + i, t.name, None, t.pass, t.binding_site);
                        }
                        return params;
                    }

                    // Pattern: my $var = shift; or my $var = shift || default; or my $var = shift // default;
                    // The declared variable's own token binds either form.
                    let binding_site = targets.places.into_iter().next().and_then(|t| t.binding_site);
                    if let Some((var_name, default)) = self.extract_shift_param(assign, right) {
                        place_param(&mut params, pulled, var_name, default, ParamPass::Positional, binding_site);
                        pulled += 1;
                        continue;
                    }

                    // Pattern: my $var = $_[N]; it leaves `@_` as it was.
                    if let Some((var_name, n)) = self.extract_subscript_param(assign, right) {
                        place_param(&mut params, pulled + n, var_name, None, ParamPass::Positional, binding_site);
                        continue;
                    }
                }

                // Not a param pattern: one that leaves `@_` alone (`my $target
                // = caller`) consumes no argument; any other ends the preamble.
                if self.touches_args(assign) {
                    break;
                }
            }
            return params;
        }

        Vec::new()
    }

    /// What a parameter unpack assigns, by place, up to the first target that
    /// takes any number of arguments: past it no place is known.
    fn unpacked_targets(&self, left: Node<'a>) -> Unpacked {
        let left = crate::cst::localized_target(left);
        let listed = self.lhs_list_elements(left);
        let list = listed.is_some();
        let mut places = Vec::new();
        for target in listed.unwrap_or_else(|| vec![left]) {
            let target = self.unpacked_target(target);
            let last = target.pass.is_rest();
            places.push(target);
            if last {
                break;
            }
        }
        Unpacked { list, places }
    }

    /// One target of an unpack. A part of a value (`$self->{a}`, `@$b`) keeps
    /// its argument in no variable, so it is nameless, as `undef` is.
    fn unpacked_target(&self, target: Node<'a>) -> UnpackedTarget {
        if let Some((name, var)) = self.lhs_variable(target).and_then(|v| Some((self.build_var_name(v)?, v))) {
            let pass = crate::model::conventions::unpacked_param_pass(&name);
            return UnpackedTarget { name, pass, binding_site: Some(var.start_position()) };
        }
        let target = crate::cst::localized_target(target);
        let one = target.is(Kind::UndefExpression) || self.entry_gives(target) == crate::model::file_analysis::EntryGives::One;
        let (name, pass) = if one { (UNNAMED_PARAM, ParamPass::Positional) } else { (UNNAMED_REST_PARAM, ParamPass::RestPositional) };
        UnpackedTarget { name: name.into(), pass, binding_site: None }
    }

    /// Extract a shift-based parameter: `my $var = shift` or `my $var = shift || default`.
    pub(super) fn extract_shift_param(&self, assign: Node<'a>, right: Node<'a>) -> Option<(String, Option<String>)> {
        let (shift_node, default) = if self.is_shift_call(right) {
            (right, None)
        } else if right.is(Kind::BinaryExpression) {
            // my $var = shift || default  or  my $var = shift // default
            let op = self.get_operator_text(right);
            if matches!(op.as_deref(), Some("||" | "//")) {
                let lhs = crate::cst::nth_element(right, 0)?;
                if self.is_shift_call(lhs) {
                    let default_node = crate::cst::nth_element(right, 1)?;
                    let default_text = default_node.utf8_text(self.source).ok()?.to_string();
                    (lhs, Some(default_text))
                } else {
                    return None;
                }
            } else {
                return None;
            }
        } else {
            return None;
        };
        let _ = shift_node;

        // Get variable name from LHS
        let left = assign.field(Field::Left)?;
        let var_name = self.get_var_text_from_lhs(left)?;
        Some((var_name, default))
    }

    /// Extract a $_[N]-based parameter: `my $var = $_[N]`, with its `N`.
    pub(super) fn extract_subscript_param(&self, assign: Node<'a>, right: Node<'a>) -> Option<(String, usize)> {
        let index = crate::cst::arg_slot_index(right, self.source)?.utf8_text(self.source).ok()?.parse().ok()?;
        let left = assign.field(Field::Left)?;
        Some((self.get_var_text_from_lhs(left)?, index))
    }

    /// A `shift` of the argument array: bare, `shift()`, or `shift @_`.
    pub(super) fn is_shift_call(&self, node: Node<'a>) -> bool {
        crate::cst::shifts_arg_array(node, self.source)
    }

    /// Whether `node` reads or hands on the sub's argument array: `@_` or
    /// `$_[N]` by name, a bare `shift` / `pop` (which default to it), and
    /// `&f;` / `goto &f` (which pass it on). Perl has no other way to. A
    /// callable written in `node` has an argument array of its own.
    pub(super) fn touches_args(&self, node: Node<'a>) -> bool {
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            let hit = match n.kind_of() {
                Kind::Array | Kind::ContainerVariable => crate::cst::names_arg_array(n, self.source),
                Kind::GotoExpression => true,
                Kind::FunctionCallExpression => crate::cst::hands_args_on(self.syntax, n, self.source),
                _ => crate::cst::bare_list_end_taken(n, self.source).is_some(),
            };
            if hit {
                return true;
            }
            stack.extend(crate::cst::NodeExt::elements(&n).filter(|c| !crate::cst::is_callable_boundary(c.kind_of())));
        }
        false
    }

    pub(super) fn extract_signature_params(&self, sig: Node<'a>) -> Vec<ParamInfo> {
        let mut params = Vec::new();
        for j in 0..sig.named_child_count() {
            if let Some(param) = sig.named_child(j) {
                match param.kind_of() {
                    Kind::MandatoryParameter => {
                        if let Some(var) = self.first_var_child(param) {
                            params.push(ParamInfo { name: var, default: None, pass: ParamPass::Positional, key: None, invocant: Invocant::No, binding_site: Some(param.start_position()) });
                        }
                    }
                    Kind::OptionalParameter => {
                        let var = self.first_var_child(param);
                        let default = param.field(Field::Default)
                            .or_else(|| {
                                let nc = param.named_child_count();
                                if nc >= 2 { param.named_child(nc - 1) } else { None }
                            })
                            .and_then(|d| d.utf8_text(self.source).ok())
                            .map(|s| s.to_string());
                        if let Some(name) = var {
                            params.push(ParamInfo { name, default, pass: ParamPass::Positional, key: None, invocant: Invocant::No, binding_site: Some(param.start_position()) });
                        }
                    }
                    Kind::NamedParameter => {
                        if let Some(name) = self.first_var_child(param) {
                            let default = param.field(Field::Default)
                                .and_then(|d| d.utf8_text(self.source).ok())
                                .map(|s| s.to_string());
                            let key = Some(crate::model::conventions::PERL_SPELLINGS.strip_sigils(&name).to_string());
                            params.push(ParamInfo { name, default, pass: ParamPass::Named, key, invocant: Invocant::No, binding_site: Some(param.start_position()) });
                        }
                    }
                    Kind::SlurpyParameter => {
                        if let Some(var) = self.first_var_child(param) {
                            let pass = slurpy_pass(param);
                            params.push(ParamInfo { name: var, default: None, pass, key: None, invocant: Invocant::No, binding_site: Some(param.start_position()) });
                        }
                    }
                    Kind::Scalar | Kind::Array | Kind::Hash => {
                        if let Ok(text) = param.utf8_text(self.source) {
                            params.push(ParamInfo { name: text.to_string(), default: None, pass: slurpy_pass(param), key: None, invocant: Invocant::No, binding_site: Some(param.start_position()) });
                        }
                    }
                    _ => {}
                }
            }
        }
        params
    }

    /// `input` is the owner of the keys the callable takes by name: a
    /// `:$name` parameter is one declaration spelled two ways, the variable
    /// the body reads and the key a call passes, paired at minting.
    pub(super) fn record_signature_params(&mut self, sub_node: Node<'a>, params: &[ParamInfo], input: Option<HashKeyOwner>) {
        // For signature syntax, params come from the signature node
        for i in 0..sub_node.child_count() {
            if let Some(sig) = sub_node.child(i) {
                if sig.is(Kind::Signature) {
                    // A signature binds its positional parameters from `@_` in
                    // order, past the receiver a `method` is handed.
                    let mut param_idx = params.iter().take_while(|p| p.is_supplied()).count();
                    let scope = self.current_scope();
                    let mut slot = param_idx as u32;
                    for j in 0..sig.named_child_count() {
                        if let Some(param_node) = sig.named_child(j) {
                            if param_idx < params.len() {
                                let p = &params[param_idx];
                                let sigil = p.name.chars().next().unwrap_or('$');
                                let decl_kind = DeclKind::Param;
                                // The parameter's variable declares it; the
                                // parameter is in force past its own default,
                                // so `$x = $x` reads the outer `$x` and a
                                // later default reads an earlier parameter.
                                let var = crate::cst::NodeExt::elements(&param_node)
                                    .find(|c| matches!(c.kind_of(), Kind::Scalar | Kind::Array | Kind::Hash))
                                    .unwrap_or(param_node);
                                let id = self.add_symbol(
                                    p.name.clone(),
                                    SymKind::Variable,
                                    node_to_span(var),
                                    node_to_span(var),
                                    SymbolDetail::Variable { sigil, decl_kind, initializer: crate::model::file_analysis::Initializer::Opaque, keys_of: None },
                                );
                                let from = param_node.end_position();
                                self.symbols.edit(id, |s| *s.in_force = Some(from));
                                // TODO(slurpy-parameter): a slurpy parameter is the window's
                                // tail from `slot` on: a `Tail(slot)` read of `@_` minted here,
                                // never a branch at the reader.
                                // TODO(named-parameter-default): `:$s = D` gives the
                                // parameter no type. Rule: it holds what a call passes
                                // by its key (open until TODO(named-arg-binding) binds
                                // it), or `D` where no call names it, read as a
                                // positional default is (`push_param_slot`).
                                if p.pass == ParamPass::Positional {
                                    self.push_param_slot(&p.name, scope, slot, param_node, var);
                                }
                                if p.pass.takes_position() {
                                    slot += 1;
                                }
                                if let (Some(bare), Some(owner)) = (p.key.clone(), &input) {
                                    let var_span = node_to_span(var);
                                    let key_span = Span {
                                        start: Point::new(var_span.end.row, var_span.end.column.saturating_sub(bare.len())),
                                        end: var_span.end,
                                    };
                                    let key = self.add_symbol(
                                        bare,
                                        SymKind::HashKeyDef,
                                        node_to_span(param_node),
                                        key_span,
                                        SymbolDetail::HashKeyDef { owner: owner.clone(), is_dynamic: false },
                                    );
                                    self.pair_co_declared(id, key);
                                }
                                param_idx += 1;
                            }
                        }
                    }
                    return;
                }
            }
        }
        // Legacy params: they'll be picked up as normal variable_declaration nodes
    }

    /// Parameter `name` of the callable owning `scope`, declared by `param`
    /// at its variable `var`, is `@_`'s slot `slot`: it holds what the
    /// window holds there, so a call's argument reaches it as it reaches an
    /// `@_` unpack, or its default where the call leaves it out.
    fn push_param_slot(&mut self, name: &str, scope: ScopeId, slot: u32, param: Node<'a>, var: Node<'a>) {
        use crate::cst::AssignOp;
        use crate::model::file_analysis::EntryGives;
        use crate::model::witnesses::{ListEntry, ProjectionStep, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let w = |attachment, payload, span| Witness { attachment, source: WitnessSource::Builder("signature_param".into()), payload, span };
        let window = |step| WitnessPayload::Projected {
            base: WitnessAttachment::Variable { name: crate::model::conventions::ARGUMENT_ARRAY.into(), scope },
            step,
        };
        let (at, passed) = (node_to_span(param), node_to_span(var));
        let payload = match param.field(Field::Default) {
            // Read on the variable's own token, before the body takes
            // anything off `@_`.
            None => {
                self.push_witness(w(WitnessAttachment::Expr(passed), window(ProjectionStep::ArrayIndex(slot as i32)), passed));
                WitnessPayload::Edge(WitnessAttachment::Expr(passed))
            }
            // `$x //= D` is `$x // D` of the argument: what was passed
            // stands on the variable's own token.
            Some(default) if matches!(crate::cst::assign_op(param), Some(AssignOp::OrElse | AssignOp::DefinedOr)) => {
                self.push_witness(w(WitnessAttachment::Expr(passed), window(ProjectionStep::ArrayIndex(slot as i32)), passed));
                self.push_fallback_arms(at, (WitnessPayload::Edge(WitnessAttachment::Expr(passed)), passed), default);
                WitnessPayload::Edge(WitnessAttachment::Expr(at))
            }
            // `$x = D` is the first value of `(@_[slot..], D)`: an argument
            // passed, undef among them, stands before the default, which
            // runs only where none is.
            Some(default) => {
                self.emit_expr_witness(default);
                // `= @$k` holds what the scalar it fills reads of `@$k`.
                let clause = Span { start: passed.end, end: at.end };
                let value = self.slot_value(default);
                let entry = |of, gives| ListEntry { value: WitnessAttachment::Expr(of), gives };
                let list = vec![entry(passed, EntryGives::List), entry(clause, EntryGives::OneIfReached)];
                self.push_witness(w(WitnessAttachment::Expr(clause), value, node_to_span(default)));
                self.push_witness(w(WitnessAttachment::Expr(passed), window(ProjectionStep::Tail(slot)), passed));
                self.push_witness(w(WitnessAttachment::Expr(at), WitnessPayload::Tuple(list), at));
                WitnessPayload::Projected { base: WitnessAttachment::Expr(at), step: ProjectionStep::ArrayIndex(0) }
            }
        };
        let start = Span { start: at.start, end: at.start };
        self.push_witness(w(WitnessAttachment::Variable { name: name.to_string(), scope }, payload, start));
    }

    /// Apply plugin `param_types()` rules to a sub declaration: for every rule
    /// whose `method` matches (or is `None` = any method) and whose named param
    /// is present, assert the param's type in the bag, holding only where the
    /// enclosing package isa the rule's `in_role` (`WitnessPayload::Where`).
    /// The builder cannot check that gate (the ancestor may be reachable only
    /// cross-file), so each query opens it with the ancestry its reader sees.
    /// Called inside the sub scope (like `detect_first_param_type`).
    pub(super) fn apply_param_type_manifest(&mut self, method: &str, params: &[ParamInfo], node: Node<'a>) {
        // No rules → skip the alloc every sub declaration would otherwise pay.
        if self.param_type_manifest.is_empty() && self.param_type_wildcards.is_empty() && self.config_slots.is_empty() {
            return;
        }
        // Action attributes (`:Local`, `:Chained`, `:Args`, …) are the only
        // honest signal that a controller sub is a dispatch *action* — the slot
        // that actually receives `$c`. `requires_action_attr` rules gate on it.
        // Skip the CST walk + Vec alloc entirely when no loaded rule uses it.
        let has_action_attr = self.any_requires_action_attr
            && node
                .field(Field::Attributes)
                .map_or(false, |a| a.named_child_count() > 0);

        // Collected before mutating self: the manifest borrow can't be held
        // while pushing.
        let mut to_gate: Vec<PluginParam> = Vec::new();

        // Named rules: only those keyed to exactly this method name.
        if let Some(rules) = self.param_type_manifest.get(method) {
            Self::collect_param_type_matches(rules, params, has_action_attr, method, &mut to_gate);
        }

        // Wildcard rules: method is None — apply to every sub in the class.
        let wildcards = std::mem::take(&mut self.param_type_wildcards);
        Self::collect_param_type_matches(&wildcards, params, has_action_attr, method, &mut to_gate);
        self.param_type_wildcards = wildcards;

        let scope = self.current_scope();
        // A parameter loaders hand their config to is typed at enrichment,
        // from every load; what the manifest states of it is held back for
        // when no load answers. A bag holding both would let the stated
        // class outvote the gathered shape.
        for slot in self.config_slots.get(method).cloned().unwrap_or_default() {
            // The object comes first among the parameters.
            let Some(param) = params.get(slot.place as usize + 1).filter(|p| p.name.starts_with('$')) else { continue };
            let stated = to_gate.iter().position(|p| p.variable == param.name && p.in_role == slot.class);
            let fallback = stated.map(|i| to_gate.remove(i).ty).map(|ty| self.plugin_code.value(&ty, None));
            self.loader_config_params.push(crate::model::file_analysis::LoaderConfigParam { variable: param.name.clone(), scope, slot, fallback });
        }
        for PluginParam { plugin, variable, in_role, ty } in to_gate {
            let value = self.plugin_code.value(&ty, None);
            // Anchored at the parameter's binding token, like every other
            // parameter assertion: the declaration's own write marker
            // retires only what lies strictly before it.
            let span = params
                .iter()
                .find(|p| p.name == variable)
                .and_then(|p| p.binding_site)
                .map(|p| Span { start: p, end: p })
                .unwrap_or_else(|| node_to_span(node));
            let Some(package) = self.current_package.clone() else { continue };
            self.push_witness(crate::model::witnesses::Witness {
                attachment: crate::model::witnesses::WitnessAttachment::Variable { name: variable, scope },
                source: crate::model::witnesses::WitnessSource::Plugin(plugin),
                payload: crate::model::witnesses::WitnessPayload::Where {
                    question: Box::new(crate::model::file_analysis::Question::Descends {
                        class: package,
                        tests: vec![crate::model::file_analysis::AncestorTest::Is(in_role)],
                    }),
                    then: Box::new(value.into()),
                    otherwise: None,
                },
                span: Span { start: span.start, end: span.start },
            });
        }
    }

    /// Inner fold for `apply_param_type_manifest`: collect matching
    /// facts into `out`. Pure — no self
    /// borrow, so it can be called while `param_type_wildcards` is temporarily
    /// moved out. The `in_role` gate rides each; ancestry is checked at
    /// query time, not here.
    fn collect_param_type_matches(
        rules: &[(String, plugin::ParamType)],
        params: &[ParamInfo],
        has_action_attr: bool,
        sub_name: &str,
        out: &mut Vec<PluginParam>,
    ) {
        for (plugin, r) in rules {
            // Attribute-gated rule: fires on attributed actions plus the
            // rule's own name-dispatched exemptions (`implicit_action_names`
            // — plugin-declared, so core carries no framework vocabulary).
            if r.requires_action_attr
                && !has_action_attr
                && !r.implicit_action_names.iter().any(|n| n == sub_name)
            {
                continue;
            }
            // Each parameter takes one value up to a slurpy one, so a
            // value's place is its parameter's index.
            let crate::model::file_analysis::SlotPlace::FromStart(at) = r.param else { continue };
            if let Some(p) = params.get(at as usize) {
                if p.name.starts_with('$') {
                    out.push(PluginParam { plugin: plugin.clone(), variable: p.name.clone(), in_role: r.in_role.clone(), ty: r.ty.clone() });
                }
            }
        }
    }

    /// The receiver a `method` supplies: `$self` holds the object the call is
    /// made on, taken off `@_` before the body runs. `head` is the token
    /// that names the method (an anonymous one's keyword), where `$self` is
    /// declared: no token of its own binds it, so `flag_receiver_symbols`
    /// cannot reach it.
    fn hold_supplied_receiver(&mut self, params: &[ParamInfo], node: Node<'a>, head: Node<'a>, package: Option<String>) {
        use crate::model::conventions::ARGUMENT_ARRAY;
        use crate::model::witnesses::{ProjectionStep, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let Some(receiver) = params.first().filter(|p| p.is_supplied()) else { return };
        let (scope, span) = (self.current_scope(), node_to_span(head));
        let id = self.add_symbol(
            receiver.name.clone(),
            SymKind::Variable,
            span,
            span,
            SymbolDetail::Variable { sigil: '$', decl_kind: DeclKind::Param, initializer: crate::model::file_analysis::Initializer::Opaque, keys_of: None },
        );
        self.symbols.edit(id, |s| *s.flags |= SymbolFlags::RECEIVER);
        // Said and not guessed, so a guard may test it: no assumed bound.
        if let Some(package) = package {
            let object = StatedType::first_param(package);
            self.push_value_witness(receiver.name.clone(), scope, span.start, WitnessPayload::over_invocant(object.clone()));
            self.arg_window_seeds.push((scope, node_to_span(node), vec![object], None));
        }
        // The object the call names, with what it holds, read off `@_` here,
        // before it is taken.
        let w = |attachment, payload, span| Witness { attachment, source: WitnessSource::Builder("invocant".into()), payload, span };
        let object = WitnessPayload::Projected {
            base: WitnessAttachment::Variable { name: ARGUMENT_ARRAY.into(), scope },
            step: ProjectionStep::ArrayIndex(0),
        };
        self.push_witness(w(WitnessAttachment::Expr(span), object, span));
        let held = WitnessPayload::Edge(WitnessAttachment::Expr(span));
        self.push_witness(w(WitnessAttachment::Variable { name: receiver.name.clone(), scope }, held, Span { start: span.start, end: span.start }));
        // A signature reads `@_` whole, as the parameters' places count it.
        let entered = (0..node.child_count()).filter_map(|i| node.child(i)).find(|c| c.is(Kind::Signature)).unwrap_or(head);
        self.record_named_edits(entered, ARGUMENT_ARRAY.to_string(), scope, vec![(crate::model::file_analysis::WriteKey::Shift, None)]);
    }

    /// `package` is the class the sub belongs to.
    pub(super) fn detect_first_param_type(&mut self, params: &[ParamInfo], node: Node<'a>, package: Option<String>) {
        let invocant = params
            .iter()
            .find(|p| p.is_invocant() && p.name.starts_with('$'));
        let invocant = match invocant {
            Some(p) => p.clone(),
            None => return,
        };

        if let Some(pkg) = package {
            let (scope, span) = (self.current_scope(), node_to_span(node));
            self.push_invocant_type(&invocant, pkg, scope, span, None);
        }
    }

    /// Type `invocant` (and the head of `@_`'s window) as the class the sub
    /// at `span` is called on. Nothing states it, so it is also an assumed
    /// bound on the parameter: a guard there tests what a caller passed,
    /// never the guess (docs/adr/declared-bounds.md §Assumed bounds). Under
    /// a `guess`, the value holds only where the sub reads as a method
    /// (`Question::ReadsAsMethod`).
    pub(super) fn push_invocant_type(&mut self, invocant: &ParamInfo, pkg: String, scope: ScopeId, span: Span, guess: Option<InvocantSaid>) {
        let head = self.type_invocant(invocant, pkg, scope, span, guess);
        // `@_`'s argument window for this scope, headed by the same
        // invocant, laid after the walk with the scopes that have none.
        self.arg_window_seeds.push((scope, span, vec![head], guess));
    }

    /// The parameter's half of `push_invocant_type`.
    fn type_invocant(&mut self, invocant: &ParamInfo, pkg: String, scope: ScopeId, span: Span, guess: Option<InvocantSaid>) -> StatedType {
        use crate::model::witnesses::{Evidence, Extent, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let head = StatedType::first_param(pkg);
        // Anchored at the invocant's binding token: the declaration's
        // own write marker retires only what lies strictly before it.
        let at = invocant
            .binding_site
            .map(|p| Span { start: p, end: p })
            .unwrap_or(span);
        let value = WitnessPayload::over_invocant(head.clone());
        self.push_value_witness(invocant.name.clone(), scope, at.start, super::infra::guessed(value, None, guess));
        self.push_witness(Witness {
            attachment: WitnessAttachment::Variable { name: invocant.name.clone(), scope },
            source: WitnessSource::Builder("assumed_invocant".into()),
            payload: super::infra::guessed(
                WitnessPayload::Bound { ty: head.clone().into(), evidence: Evidence::Assumed, extent: Extent::Entry },
                None,
                guess,
            ),
            span: Span { start: at.start, end: at.start },
        });
        head
    }

    /// Post-walk: the object a wrapping body is handed is its invocant, and
    /// ahead of it, one that runs in the method's place is handed what the
    /// method was. Another class running it (a role's, a child's) says what
    /// it passes; until one does, both are read as the package's own.
    pub(super) fn state_wrapping_bodies(&mut self) {
        use crate::model::witnesses::{Evidence, Extent, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let bodies = std::mem::take(&mut self.wrapping_bodies);
        if bodies.is_empty() {
            return;
        }
        let scopes: std::collections::HashMap<SymbolId, ScopeId> =
            self.scopes.iter().filter_map(|s| Some((s.owner?, s.id))).collect();
        let mut stated: std::collections::HashSet<SymbolId> = Default::default();
        for WrappingBody { callable, package, around } in bodies {
            let body = match self.callable_at(callable) {
                Some(WitnessAttachment::Symbol(body)) => Some(body),
                Some(WitnessAttachment::Member { owner, name, .. }) => self.symbols.qualified_callables(&name, &owner).next().map(|s| s.id),
                _ => None,
            };
            let Some((body, &scope)) = body.and_then(|b| Some((b, scopes.get(&b)?))) else { continue };
            // One body under several names is handed the object once.
            if !stated.insert(body) {
                continue;
            }
            let SymbolDetail::Sub { params, .. } = &self.symbols[body.0 as usize].detail else { continue };
            let object = usize::from(around.is_some());
            let scalar = |p: &&ParamInfo| p.name.starts_with('$');
            let original = around.as_ref().and(params.first()).filter(scalar).cloned();
            let invocant = params.get(object).filter(scalar).cloned();
            let span = self.symbols[body.0 as usize].span;
            // What `@_` holds, in order.
            let mut handed = Vec::new();
            if let Some((name, nth)) = around {
                let above = self.wrappers.get(&(package.clone(), name.clone())).map_or(0, |all| all - nth);
                let held = StatedType::callable(Some(WitnessAttachment::beneath(package.clone(), name, above + 1)));
                if let Some(original) = original {
                    let at = original.binding_site.unwrap_or(span.start);
                    self.push_witness(Witness {
                        attachment: WitnessAttachment::Variable { name: original.name, scope },
                        source: WitnessSource::Builder("assumed_original".into()),
                        payload: WitnessPayload::Bound { ty: held.clone().into(), evidence: Evidence::Assumed, extent: Extent::Entry },
                        span: Span { start: at, end: at },
                    });
                }
                handed.push(held);
            }
            handed.push(match &invocant {
                Some(invocant) => {
                    self.symbols.edit(body, |s| {
                        if let SymbolDetail::Sub { params, .. } = s.detail {
                            params[object].invocant = Invocant::Stated;
                        }
                    });
                    self.type_invocant(invocant, package, scope, span, None)
                }
                None => StatedType::first_param(package),
            });
            self.arg_window_seeds.push((scope, span, handed, None));
        }
        // What a sub that wraps is handed is said, not guessed.
        self.method_or_helper_subs.retain(|c| !stated.contains(&c.sub_id));
    }

    /// Whether `pkg`'s sub `name` is a plain function, which is what decides
    /// that its first argument is not an invocant when only the package
    /// convention says it is: `pkg` exports it (an exported sub is called
    /// unqualified, with no invocant), or the file calls it as a plain
    /// function and never as a method.
    pub(super) fn is_plain_helper(&self, pkg: &str, name: &str, method_names: &std::collections::HashSet<&str>) -> bool {
        let exported = self.exported_subs.contains(&(Some(pkg.to_string()), name.to_string()));
        exported || (self.plain_called_subs.contains(&(pkg.to_string(), name.to_string())) && !method_names.contains(name))
    }

    /// The names this file calls as methods.
    pub(super) fn method_call_names(&self) -> std::collections::HashSet<&str> {
        self.refs
            .every()
            .filter(|r| matches!(r.kind, RefKind::MethodCall { .. }))
            .map(|r| crate::model::conventions::MethodToken::parse(&r.target_name).name())
            .collect()
    }

    /// Post-walk: every named sub of a package guesses that its first
    /// argument is its invocant, with what the file says of how it is
    /// called (`InvocantSaid`); the read decides (`Question::ReadsAsMethod`).
    pub(super) fn guess_invocants(&mut self) {
        let pending = std::mem::take(&mut self.method_or_helper_subs);
        let mut guessed = Vec::new();
        {
            let facts = self.package_facts();
            let method_names = self.method_call_names();
            for c in pending {
                let name = &self.symbols[c.sub_id.0 as usize].name;
                let class_pkg = facts.get(&c.package).is_some_and(PackageFacts::is_class);
                // A name that says invocant is taken at its word, as a
                // `$self` called as a function still names one.
                let said = if c.named_invocant {
                    InvocantSaid::Name
                } else if self.is_plain_helper(&c.package, name, &method_names) {
                    InvocantSaid::Function
                } else {
                    InvocantSaid::Unsaid { local_class: class_pkg }
                };
                guessed.push((c, said));
            }
        }
        for (c, said) in guessed {
            let SymbolDetail::Sub { params, .. } = &self.symbols[c.sub_id.0 as usize].detail else {
                continue;
            };
            let Some(mut invocant) = params.first().filter(|p| p.name.starts_with('$')).cloned() else { continue };
            // A sub the file says is plain has none. The rest are asked
            // where they are read, so the build places no call's keys by
            // one.
            invocant.invocant = match said.verdict() {
                Verdict::No => Invocant::No,
                Verdict::Yes => Invocant::Guessed,
            };
            self.symbols.edit(c.sub_id, |s| {
                if let SymbolDetail::Sub { params, .. } = s.detail {
                params[0].invocant = invocant.invocant;
                }
            });
            // With no named first parameter the window alone holds the
            // argument, guessed with the scopes that have none.
            if invocant.name != UNNAMED_PARAM {
                self.push_invocant_type(&invocant, c.package, c.scope, c.span, Some(said));
            }
        }
    }

    /// Every callable's stated invocant is a `RECEIVER` symbol: the
    /// variable its binding site declares. A guessed head is asked at
    /// read (`FileAnalysis::is_receiver`); consumers ask that, never the
    /// name.
    pub(super) fn flag_receiver_symbols(&mut self) {
        let receivers: Vec<(String, Point)> = self
            .symbols
            .every()
            .filter_map(|s| match &s.detail {
                SymbolDetail::Sub { params, .. } => params.first(),
                _ => None,
            })
            .filter(|p| p.is_invocant())
            .filter_map(|p| Some((p.name.clone(), p.binding_site?)))
            .collect();
        for id in self.symbols.variables_covering(receivers) {
            self.symbols.edit(id, |s| *s.flags |= crate::model::file_analysis::SymbolFlags::RECEIVER);
        }
    }

    pub(super) fn visit_variable_decl(&mut self, node: Node<'a>) {
        let keyword = self.get_decl_keyword(node, );
        let decl_kind = match keyword.as_deref() {
            Some("my") => DeclKind::My,
            Some("our") => DeclKind::Our,
            Some("state") => DeclKind::State,
            Some("field") => DeclKind::Field,
            _ => DeclKind::My,
        };

        // Collect all declared variables
        let vars = self.collect_vars_from_decl(node);
        // `my $x = …` and `(my $x, $y) = …` store into what they declare,
        // and `my $x->{k} = …` writes through it as it declares it.
        let assigned = crate::cst::is_assignment_target(self.syntax, node) || crate::cst::is_element_access_base(self.syntax, node);
        for (name, var_span) in &vars {
            let sigil = name.chars().next().unwrap_or('$');
            let sym_kind = if decl_kind == DeclKind::Field { SymKind::Field } else { SymKind::Variable };
            let detail = if decl_kind == DeclKind::Field {
                let attributes = self.collect_attributes(node).into_iter().map(|(name, _)| name).collect();
                SymbolDetail::Field { sigil, attributes }
            } else {
                SymbolDetail::Variable { sigil, decl_kind, initializer: crate::model::file_analysis::Initializer::Opaque, keys_of: None }
            };
            let sym_id = self.add_symbol(
                name.clone(),
                sym_kind,
                node_to_span(node),
                *var_span,
                detail,
            );
            let from = crate::cst::declaration_in_force_from(self.syntax, node);
            self.symbols.edit(sym_id, |s| *s.in_force = Some(from));
            if decl_kind == DeclKind::State {
                self.symbols.edit(sym_id, |s| *s.flags |= SymbolFlags::STATIC);
            }
            // A field's declaration facts ride the closed flag set (rule
            // #12): the attribute spellings become flags here, once, and
            // stay on the symbol as display text.
            if decl_kind == DeclKind::Field {
                let attributes: Vec<String> = self.collect_attributes(node).into_iter().map(|(name, _)| name).collect();
                let flags = attributes
                    .iter()
                    .filter_map(|a| crate::model::conventions::field_attribute_flag(a))
                    .fold(SymbolFlags::empty(), |acc, f| acc | f);
                self.symbols.edit(sym_id, |s| {
                    *s.flags = flags;
                    *s.attributes = attributes;
                });
            }
            self.add_ref(
                RefKind::Variable,
                *var_span,
                name.clone(),
                AccessKind::Declaration,
            );
            // `read($fh, my $buf, 10)`: declared where a call is handed it.
            if vars.len() == 1 {
                self.record_call_out_write(name, super::extract::Handed::read(node), |_| crate::model::file_analysis::Binding::Lexical(sym_id));
            }
            // A lexical declared bare starts empty, so the writes that
            // follow grow it from nothing: an array or hash with nothing in
            // it, a scalar undef. A `state` one starts so on its first run,
            // and on each later one as the last run left it (`body_joins`).
            if matches!(decl_kind, DeclKind::My | DeclKind::State) && !assigned {
                let empty = match sigil {
                    '$' => Some(StatedType::null()),
                    '@' => Some(StatedType::tuple_of(Vec::new(), ListForm::Values)),
                    '%' => Some(StatedType::no_keys(ListForm::Values)),
                    _ => None,
                };
                if let Some(empty) = empty {
                    let scope = self.current_scope();
                    self.push_witness(crate::model::witnesses::Witness {
                        attachment: crate::model::witnesses::WitnessAttachment::Variable { name: name.clone(), scope },
                        source: crate::model::witnesses::WitnessSource::Builder("declaration".into()),
                        payload: empty.into(),
                        span: Span { start: var_span.start, end: var_span.start },
                    });
                }
            }

            // Synthesize accessor methods for `field $x :reader` / `:writer`
            if decl_kind == DeclKind::Field {
                let bare_name = &name[1..]; // strip sigil
                let flags = self.symbols[sym_id.0 as usize].flags;
                let has_reader = flags.contains(SymbolFlags::READER);
                let has_writer = flags.contains(SymbolFlags::WRITER);
                let has_param = flags.contains(SymbolFlags::PARAM);
                // Bare-name sub-span of the `$x` token: synthesized
                // projections (ctor key, reader) select THIS, not the
                // sigiled var span — a rename writing a bare replacement
                // over a sigiled span would eat the `$`.
                let bare_span = Span {
                    start: Point {
                        row: var_span.start.row,
                        column: var_span.start.column + 1,
                    },
                    end: var_span.end,
                };
                // `:param(key)`, `:reader(name)`: the name written stands in
                // for the field's own.
                let attributes = self.collect_attributes(node);
                let spelled = |flag: SymbolFlags| {
                    let given = attributes.iter().find(|(a, _)| crate::model::conventions::field_attribute_flag(a) == Some(flag)).and_then(|(_, value)| *value);
                    let text = given.and_then(|v| v.utf8_text(self.source).ok()).map(str::trim).filter(|t| !t.is_empty());
                    text.zip(given).map(|(t, v)| (t.to_string(), node_to_span(v)))
                };
                let (param_name, reader_name) = (spelled(SymbolFlags::PARAM), spelled(SymbolFlags::READER));
                let writer_name = has_writer.then(|| format!("set_{}", bare_name));
                // `:param` → constructor key: `Point->new(x => …)` connects
                // to the field, mirroring Moo `has` / Class::Tiny synthesis.
                // Selection span = the field decl's bare name, so goto-def
                // from a constructor arg key lands on `field $x :param`
                // (rule #9).
                if has_param {
                    let respelled = param_name.is_some();
                    let (key, key_span) = param_name.unwrap_or_else(|| (bare_name.to_string(), bare_span));
                    if let Some(pkg) = self.current_package.clone() {
                        self.param_fields.insert(node.id(), self.declared_fills.len());
                        self.declared_fills.push(super::constructors::DeclaredFill {
                            fill: crate::model::witnesses::Fill {
                                slot: crate::model::conventions::field_slot(&pkg, name),
                                key: Some(key.clone()),
                                otherwise: None,
                            },
                            class: pkg,
                            field: Some(super::constructors::DeclaredField {
                                symbol: sym_id,
                                variable: name.clone(),
                                scope: self.current_scope(),
                                at: var_span.start,
                                set_by: writer_name.clone(),
                            }),
                        });
                    }
                    // A respelled key is no projection of the field's name.
                    if let Some(pkg) = self.current_package.as_ref().filter(|_| !respelled) {
                        self.attr_projections.push(crate::model::file_analysis::AttrProjection {
                            class: pkg.clone(),
                            attr: bare_name.to_string(),
                            kind: crate::model::file_analysis::AttrProjectionKind::CtorKey,
                        });
                    }
                    self.add_symbol(
                        key,
                        SymKind::HashKeyDef,
                        node_to_span(node),
                        key_span,
                        SymbolDetail::HashKeyDef {
                            owner: HashKeyOwner::named_input(self.current_package.clone(), "new"),
                            is_dynamic: false,
                        },
                    );
                }
                if has_reader {
                    let (reader, reader_span) = reader_name.unwrap_or_else(|| (bare_name.to_string(), bare_span));
                    let reader = self.add_symbol(
                        reader,
                        SymKind::Method,
                        node_to_span(node),
                        reader_span,
                        SymbolDetail::Sub { params: vec![], is_method: true, doc: None, opaque_return: false, is_constant: false, lexical: false, returns_own_keys: false, installs: None, prototype: None },
                    );
                    self.push_witness(crate::model::witnesses::Witness {
                        attachment: crate::model::witnesses::WitnessAttachment::Symbol(reader),
                        source: crate::model::witnesses::WitnessSource::Builder("field".into()),
                        payload: crate::model::witnesses::WitnessPayload::Edge(crate::model::witnesses::WitnessAttachment::Variable { name: name.clone(), scope: self.current_scope() }),
                        span: *var_span,
                    });
                }
                if let Some(writer_name) = writer_name {
                    self.add_symbol(
                        writer_name,
                        SymKind::Method,
                        node_to_span(node),
                        bare_span,
                        SymbolDetail::Sub {
                            params: vec![ParamInfo {
                                name: format!("${}", bare_name),
                                default: None,
                                pass: ParamPass::Positional,
                                key: None, invocant: Invocant::No,
                                binding_site: None,
                            }],
                            is_method: true,
                            doc: None,
                    opaque_return: false,
                    is_constant: false,
                    lexical: false,
                    returns_own_keys: false,
                    installs: None,
                    prototype: None,
                        },
                    );
                }
            }
        }

        // Don't recurse into children — we've already extracted what we need
        // But DO check for assignment RHS (for type inference)
        // The parent assignment_expression handles that.
    }

    /// The attributes of a node's `attributes` field, each by its name with
    /// what is written in its parens (`:param(key) :reader`).
    pub(super) fn collect_attributes(&self, node: Node<'a>) -> Vec<(String, Option<Node<'a>>)> {
        let mut attrs = Vec::new();
        if let Some(attrlist) = node.field(Field::Attributes) {
            for i in 0..attrlist.named_child_count() {
                if let Some(attr) = attrlist.named_child(i) {
                    if attr.is(Kind::Attribute) {
                        if let Some(name_node) = attr.field(Field::Name) {
                            if let Ok(name) = name_node.utf8_text(self.source) {
                                attrs.push((name.to_string(), attr.field(Field::Value)));
                            }
                        }
                    }
                }
            }
        }
        attrs
    }

    pub(super) fn visit_for(&mut self, node: Node<'a>) {
        // `for my $x (...)`, or `for my ($k, $v) (...)` taking several
        // elements a pass.
        let mut loop_vars: Vec<Node<'a>> = node.field(Field::Variable)
            .or_else(|| node.field(Field::Iterator).and_then(|it| it.field(Field::Variable)))
            .into_iter()
            .collect();
        if loop_vars.is_empty() {
            loop_vars = node.fields(Field::Variables);
        }
        let loop_vars: Vec<(Node<'a>, String)> = loop_vars
            .into_iter()
            .filter_map(|v| v.utf8_text(self.source).ok().map(|t| (v, t.to_string())))
            .collect();

        if !loop_vars.is_empty() {
            let body = node.field(Field::Block).or_else(|| node.field(Field::Body)).unwrap_or(node);
            // The list is read before the loop variables exist:
            // `for my $node ($node->kids)` reads the outer `$node`.
            let list = node.field(Field::List);
            self.queue_list_then_loop(node, list, move |b| b.open_for_vars(node, loop_vars, body));
            return;
        }

        // No loop variable: the body iterates with `$_`.
        if let (Some(list_node), Some(body)) = (node.field(Field::List), node.field(Field::Block).or_else(|| node.field(Field::Body))) {
            self.queue_list_then_loop(node, Some(list_node), move |b| {
                let topic = crate::model::conventions::TOPIC_VARIABLE;
                b.topic_rebinds.push((node, body.start_position(), &[crate::model::conventions::TOPIC_VARIABLE]));
                b.open_loop_scope(node, body, vec![topic.to_string()]);
                b.bind_looped(&[topic], list_node, body.start_position());
                b.alias_looped(node, topic, list_node, body);
            });
            return;
        }
        self.queue_children(node);
    }

    /// Walk a `for`'s list in the enclosing scope, run `open` (which pushes
    /// the loop's scope), walk the other children, then pop the scope.
    fn queue_list_then_loop(&mut self, node: Node<'a>, list: Option<Node<'a>>, open: impl FnOnce(&mut Builder<'a>) + 'a) {
        let mut steps: Vec<Box<dyn FnOnce(&mut Builder<'a>) + 'a>> = Vec::new();
        if let Some(list) = list {
            steps.push(Box::new(move |b| b.queue_node(list)));
        }
        steps.push(Box::new(open));
        for i in 0..node.child_count() {
            if let Some(child) = node.child(i) {
                if Some(child) != list {
                    steps.push(Box::new(move |b| b.queue_node(child)));
                }
            }
        }
        steps.push(Box::new(|b| { b.pop_scope(); }));
        self.queue_sequence(steps);
    }

    /// Walk `node`, which runs the expression `pass` once per element of a
    /// list. `opened` binds the topic in the pass's scope, before its walk.
    fn queue_pass(&mut self, node: Node<'a>, pass: Node<'a>, opened: impl FnOnce(&mut Builder<'a>) + 'a) {
        let mut steps: Vec<Box<dyn FnOnce(&mut Builder<'a>) + 'a>> = vec![
            Box::new(move |b| {
                let scope = b.push_scope(ScopeKind::Pass, pass, None);
                let end = crate::cst::pass_end(b.syntax, pass).end;
                b.scopes.edit(scope.0 as usize, |s| s.span.end = end);
                opened(b);
            }),
            Box::new(move |b| b.queue_node(pass)),
            Box::new(move |b| {
                b.keep_passed_element(pass);
                b.pop_scope();
            }),
        ];
        for child in (0..node.child_count()).filter_map(|i| node.child(i)).filter(|c| *c != pass) {
            steps.push(Box::new(move |b| b.queue_node(child)));
        }
        self.queue_sequence(steps);
    }

    /// The scope `for` loop `node` binds `vars` in: its body and the
    /// `continue` block that ends each pass.
    fn open_loop_scope(&mut self, node: Node<'a>, body: Node<'a>, vars: Vec<String>) {
        let scope = self.push_scope(ScopeKind::ForLoop { vars }, body, None);
        if let Some(step) = node.field(Field::Continue) {
            self.scopes.edit(scope.0 as usize, |s| s.span.end = step.end_position());
        }
    }

    /// `name` is each element of `list` itself, wherever a pass of `node` runs.
    fn alias_looped(&mut self, node: Node<'a>, name: &str, list: Node<'a>, body: Node<'a>) {
        for region in std::iter::once(body).chain(node.field(Field::Continue)) {
            self.element_aliases.push(super::aliases::ElementAlias { name: name.to_string(), list, region });
        }
    }

    fn open_for_vars(&mut self, node: Node<'a>, vars: Vec<(Node<'a>, String)>, body: Node<'a>) {
        self.open_loop_scope(node, body, vars.iter().map(|(_, n)| n.clone()).collect());

        for (var_node, var_name) in &vars {
            let sigil = var_name.chars().next().unwrap_or('$');
            self.add_symbol(
                var_name.clone(),
                SymKind::Variable,
                node_to_span(*var_node),
                node_to_span(*var_node),
                SymbolDetail::Variable { sigil, decl_kind: DeclKind::ForVar, initializer: crate::model::file_analysis::Initializer::Opaque, keys_of: None },
            );
            self.add_ref(
                RefKind::Variable,
                node_to_span(*var_node),
                var_name.clone(),
                AccessKind::Declaration,
            );
        }

        // Accumulate loop variable values for constant folding
        // for my $x (qw(a b c)) → $x => ["a", "b", "c"]
        if let Some(list_node) = node.field(Field::List) {
            let mut values = self.known_names(list_node);
            // CG-3a: `for my $tag (_all_html_tags()) { *$tag = sub {...} }`
            // (CGI.pm). When the loop source is a call to a same-file sub
            // whose body is a literal qw/list return, fold that sub's
            // literal return into the loop var so the glob-install names
            // resolve. Non-literal local subs (or a cross-file callee)
            // yield nothing → loop var stays dynamic and glob synthesis
            // skips (no fabrication).
            if values.is_empty() {
                values = self.fold_local_sub_literal_return(list_node);
            }
            let [(_, single)] = vars.as_slice() else {
                // Several names a pass: name i takes elements i, i+n, ….
                let n = vars.len();
                for (i, (_, var_name)) in vars.iter().enumerate() {
                    let mine = values.iter().skip(i).step_by(n).cloned().collect();
                    self.write_iteration(var_name, body.start_position(), mine);
                }
                let names: Vec<&str> = vars.iter().map(|(_, name)| name.as_str()).collect();
                self.bind_looped(&names, list_node, body.start_position());
                return;
            };
            let var_name = single.clone();
            // Form 2 (loop-push re-export): a body that does
            // `push @EXPORT, @{"${var}::EXPORT"}` re-exports each module
            // the loop iterates over. Mint an edge per statically
            // resolvable list element. Dynamic lists fold to `values`
            // empty → no edge (honest). Done before the move of
            // `values` into the constant table.
            if !values.is_empty() {
                if let Some(body) = node
                    .field(Field::Block)
                    .or_else(|| node.field(Field::Body))
                {
                    if self.body_has_symbolic_export_push(body, &var_name) {
                        for module in &values {
                            self.record_reexport_edge(module);
                        }
                    }
                }
            }
            // Each pass binds the name where its scope starts: the
            // list is read outside it.
            self.write_iteration(&var_name, body.start_position(), values);
            self.bind_looped(&[&var_name], list_node, body.start_position());
            self.alias_looped(node, &var_name, list_node, body);
        }
    }

    /// The `$e` of `catch ($e) { … }`, declared in the catch block's scope
    /// (just opened): whatever was thrown, which nothing here types.
    fn declare_caught(&mut self, block: Node<'a>) {
        let Some(stmt) = self.syntax.parent(block).filter(|p| p.is(Kind::TryStatement)) else { return };
        if stmt.field(Field::CatchBlock) != Some(block) {
            return;
        }
        let Some(var) = stmt.field(Field::CatchExpr) else { return };
        let Ok(name) = var.utf8_text(self.source) else { return };
        let name = name.to_string();
        let sigil = name.chars().next().unwrap_or('$');
        self.add_symbol(
            name.clone(),
            SymKind::Variable,
            node_to_span(var),
            node_to_span(var),
            SymbolDetail::Variable { sigil, decl_kind: DeclKind::My, initializer: crate::model::file_analysis::Initializer::Opaque, keys_of: None },
        );
        self.add_ref(RefKind::Variable, node_to_span(var), name, AccessKind::Declaration);
    }

    /// A `map` / `grep` block's `$_`, a `sort` block's `$a` and `$b`: each
    /// an element of the list the call is given. (`map EXPR, LIST` binds its
    /// own, `queue_pass`.)
    fn bind_callback_topics(&mut self, block: Node<'a>) {
        let Some(call) = self.syntax.parent(block) else { return };
        if call.field(Field::Callback) != Some(block) {
            return;
        }
        let Some(list) = call.field(Field::List) else { return };
        let names: &[&str] = match call.kind_of() {
            Kind::MapGrepExpression => &[crate::model::conventions::TOPIC_VARIABLE],
            Kind::SortExpression => &crate::model::conventions::SORT_OPERANDS,
            _ => return,
        };
        for name in names {
            self.bind_element(name, list, block.start_position());
        }
        // A `map` pass's value reads `$_` as bound here.
        if call.is(Kind::MapGrepExpression) {
            if let Some(pass) = crate::cst::map_pass_value(call) {
                self.emit_expr_witness(pass);
            }
        }
    }

    /// The names a `for` binds each pass. Over one array and nothing else
    /// Perl walks the array itself, so a value the body pushes gets its pass
    /// (`for (@todo) { push @todo, more($_) }`): a name holds an element of
    /// the array as each pass finds it. Over anything else it walks a list
    /// made before the first pass. Of several names each takes its own places
    /// of the list (`for my ($k, $v) (%h)`).
    fn bind_looped(&mut self, names: &[&str], iterable: Node<'a>, at: Point) {
        use crate::model::witnesses::{ProjectionStep, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let deref = crate::cst::deref_sigil(self.syntax, iterable) == Some(crate::model::conventions::Sigil::Array);
        let operand = if deref { crate::cst::deref_operand_expr(iterable) } else { None };
        let var = match operand {
            Some(operand) => operand.is(Kind::Scalar).then_some(operand),
            None => (deref && iterable.is(Kind::Array)).then_some(iterable),
        };
        let text = var.and_then(|v| v.utf8_text(self.source).ok()).filter(|t| !crate::model::conventions::is_argument_array(t));
        let placed = |i: usize| ProjectionStep::ListElement { at: i as u32, every: names.len() as u32 };
        let list = self.emit_outside(iterable);
        // The array is named outside the scope the loop binds in.
        let bound = self.scope_stack.pop();
        let scope = self.current_scope();
        let array = text.map(|t| self.binding_key_in(t, iterable.start_position(), scope));
        self.scope_stack.extend(bound);
        // Where the loop binds that very name (`for (@$_)`), the body has no
        // name for the array: `$_` there is an element of it.
        let inner = self.current_scope();
        let Some(binding) = array.filter(|a| names.iter().all(|n| self.binding_key_in(n, at, inner) != *a)) else {
            for (i, name) in names.iter().enumerate() {
                self.push_element(name, list.clone(), placed(i), at);
            }
            return;
        };
        // Each pass takes its elements where the body starts, whoever reads
        // the names later.
        let taken = WitnessAttachment::Expr(Span { start: at, end: at });
        let array = WitnessAttachment::Place(Box::new(crate::model::file_analysis::Place::variable(binding)));
        self.push_witness(Witness {
            attachment: taken.clone(),
            source: WitnessSource::Builder("iteration".into()),
            payload: match operand.is_some() {
                true => WitnessPayload::Projected { base: array, step: ProjectionStep::Deref { hash: false } },
                false => WitnessPayload::Edge(array),
            },
            span: Span { start: at, end: at },
        });
        for (i, name) in names.iter().enumerate() {
            self.push_element(name, taken.clone(), placed(i), at);
        }
    }

    /// The witnesses of a list read outside the scope being visited, which
    /// binds names in it (`for my $n (@$n)`, `map { … } @$_` read the outer
    /// name).
    fn emit_outside(&mut self, list: Node<'a>) -> crate::model::witnesses::WitnessAttachment {
        let bound = self.scope_stack.pop();
        self.emit_expr_witness(list);
        self.scope_stack.extend(bound);
        crate::model::witnesses::WitnessAttachment::Expr(node_to_span(list))
    }

    /// `name`, in the scope being visited, holds each element of `iterable`
    /// from `at` on: a loop variable, `$_` in a loop or a `map`/`grep`
    /// block, `$a`/`$b` in a `sort` block.
    pub(super) fn bind_element(&mut self, name: &str, iterable: Node<'a>, at: Point) {
        let list = self.emit_outside(iterable);
        self.push_element(name, list, crate::model::witnesses::ProjectionStep::EACH_LISTED, at);
    }

    /// `name` holds, from `at` on, what `step` reads off `base`.
    fn push_element(&mut self, name: &str, base: crate::model::witnesses::WitnessAttachment, step: crate::model::witnesses::ProjectionStep, at: Point) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let scope = self.current_scope();
        // Each pass binds the name afresh: an element nothing types is
        // still this binding, never the one around it (`$_` of an outer
        // `map` inside an inner `grep` over untyped rows).
        self.push_witness(Witness {
            attachment: WitnessAttachment::Variable { name: name.to_string(), scope },
            source: WitnessSource::Builder("iteration".into()),
            payload: WitnessPayload::Reset,
            span: Span { start: at, end: at },
        });
        self.push_witness(Witness {
            attachment: WitnessAttachment::Variable { name: name.to_string(), scope },
            source: WitnessSource::Builder("iteration".into()),
            payload: WitnessPayload::Projected {
                base,
                step,
            },
            span: Span { start: at, end: at },
        });
    }

    /// Statement-modifier loop: `EXPR for LIST` / `EXPR foreach LIST`.
    ///
    /// mk_classdata-in-LOOP (Catalyst.pm/Controller.pm, ~205 FPs):
    /// `__PACKAGE__->mk_classdata($_) for qw/a b c/` and
    /// `mk_classdata($_) for (LIST)` install one class-data accessor per list
    /// element. The implicit loop var (`$_`) is the call arg; the literal qw/
    /// list is the authoritative name source — same producer as the direct
    /// `mk_classdata('name')` form, just driven by the loop list. Non-literal
    /// lists (an array var, computed) fold to nothing → no synthesis.
    pub(super) fn visit_postfix_for(&mut self, node: Node<'a>) {
        // The `list` field can point at the `(` paren for the
        // `... for (LIST)` form (the child_by_field_name paren gotcha), so the
        // list payload is read off the second named child instead — `[call,
        // list]`. `extract_string_list` folds qw / paren-list / constants.
        let mut topic_values = Vec::new();
        if let (Some(call), Some(list_node)) = (crate::cst::nth_element(node, 0), crate::cst::nth_element(node, 1)) {
            let names = self.extract_string_list(list_node);
            if !names.is_empty() && self.is_class_accessor_loop_body(call) {
                self.emit_class_accessor_symbols(call, &names);
            }
            topic_values = names.into_iter().map(|(n, _)| n).collect();
        }
        // The statement-modifier topic: `EXPR for qw(...)` runs EXPR once
        // per element with `$_` bound — fold `$_` over the literal list
        // for the body visit so registration loops expand
        // (`$app->helper($_ => …) for qw(a b c)` is N registrations).
        // Bound from the statement's start (EXPR precedes LIST in the
        // source) to its end, where the outer topic resumes.
        if !topic_values.is_empty() {
            self.with_topic(node, topic_values);
        }
        self.topic_rebinds.push((node, node.start_position(), &[crate::model::conventions::TOPIC_VARIABLE]));
        if let (Some(region), Some(list)) = (crate::cst::nth_element(node, 0), crate::cst::nth_element(node, 1)) {
            self.element_aliases.push(super::aliases::ElementAlias { name: crate::model::conventions::TOPIC_VARIABLE.to_string(), list, region });
            return self.queue_pass(node, region, move |b| b.bind_looped(&[crate::model::conventions::TOPIC_VARIABLE], list, region.start_position()));
        }
        self.queue_children(node);
    }

    /// Is `node` a `mk_classdata`/`mk_classaccessor` call whose single arg is the
    /// loop var (`$_` or a named scalar)? The shape that, under a statement-
    /// modifier loop, installs one accessor per list element. Both the bare
    /// `mk_classdata($_)` and `__PACKAGE__->mk_classdata($_)` forms qualify;
    /// the callee name is the signal (rule #10), not the invocant.
    pub(super) fn is_class_accessor_loop_body(&self, node: Node<'a>) -> bool {
        let (callee, args) = match node.kind_of() {
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
                (node.field(Field::Function), node.field(Field::Arguments))
            }
            Kind::MethodCallExpression => {
                (node.field(Field::Method), node.field(Field::Arguments))
            }
            _ => return false,
        };
        let Some(callee) = callee else { return false };
        if !matches!(
            callee.utf8_text(self.source).ok(),
            Some("mk_classdata") | Some("mk_classaccessor")
        ) {
            return false;
        }
        // Single scalar arg — the loop var the list feeds. Anything else
        // (a literal name, multiple args) is the non-loop form handled by
        // `visit_group_accessors` directly, or not a per-element install.
        args.is_some_and(|a| a.is(Kind::Scalar))
    }

    pub(super) fn add_fold_range(&mut self, node: Node<'a>) {
        let start = node.start_position().row;
        let end = node.end_position().row;
        if end > start {
            self.fold_ranges.push(FoldRange {
                start_line: start,
                end_line: end,
                kind: FoldKind::Region,
            });
        }
    }
}

/// The rest a signature's array or hash collects: an array the leftover
/// places, a hash the leftover pairs. A scalar takes its one place.
pub(super) fn slurpy_pass(param: Node<'_>) -> ParamPass {
    let var = if param.is(Kind::SlurpyParameter) {
        param.elements().find(|c| matches!(c.kind_of(), Kind::Array | Kind::Hash))
    } else {
        Some(param)
    };
    match var.map(|v| v.kind_of()) {
        Some(Kind::Array) => ParamPass::RestPositional,
        Some(Kind::Hash) => ParamPass::RestNamed,
        _ if param.is(Kind::SlurpyParameter) => ParamPass::RestPositional,
        _ => ParamPass::Positional,
    }
}

/// What a plugin's `param_types()` says one parameter holds, where the
/// enclosing package is an `in_role`.
struct PluginParam {
    plugin: String,
    variable: String,
    in_role: String,
    ty: plugin::Code,
}
