//! Expression witness emission: literal typing, `expr_payload`,
//! `emit_expr_witness`, return/branch-arm witnesses, operator typing.

use crate::solver::graph::LookupBy;
use super::demand::Way;
use super::*;
use crate::cst::KnownText;

impl<'a> Builder<'a> {
    /// Compute the right `WitnessPayload` shape for an expression node.
    /// Single dispatch — every rvalue node, whether it appears as a
    /// return body, ternary arm, RHS of assignment, or anywhere else,
    /// runs through here. Two categories:
    ///
    /// - **Closed under syntax** (literals, constructors, arithmetic,
    ///   regexp): walker bakes a stated type from the node kind
    ///   alone. There's nothing to resolve — `42` is `Numeric` no
    ///   matter what.
    /// - **Name-dependent / compound** (variables, calls, ternaries):
    ///   walker emits `Edge(...)` to the attachment that carries the
    ///   resolved type. Registry materialization chases at query
    ///   time. Ternaries Edge to their own `Expr(span)` since the
    ///   per-arm witnesses live there.
    /// A hash literal as its structure: literal keys carry edges to their
    /// values (`{ host => 'x' }` reads `HashWithKeys{[("host", String)],
    /// closed}`). A spread element (`%$other`, `%other`, `@_`) merges what
    /// it holds at the read; a dynamic key opens it.
    pub(super) fn hash_literal_payload(
        &mut self,
        node: Node<'a>,
        form: crate::model::file_analysis::ListForm,
    ) -> crate::model::witnesses::WitnessPayload {
        use crate::model::witnesses::{Composite, HashPart, WitnessAttachment, WitnessPayload};
        // A spread occupies ONE list slot but flattens to an even count
        // at runtime, so pairing skips it as a unit.
        let mut flat: Vec<Node<'a>> = Vec::new();
        crate::cst::flatten_list(crate::cst::literal_body(node), &mut flat);

        let mut parts: Vec<HashPart> = Vec::new();
        for item in crate::cst::pair_items(&flat, crate::cst::Spreads::AsUnits, self.source) {
            let (key_elem, value) = match item {
                crate::cst::PairItem::Pair(k, v) => (k, v),
                // Spread (`%other` / `%$ref` / `@_` / `@rest`): what it
                // holds merges in. Arrays included: `my %h = (default => 1,
                // @_)` is the canonical args-with-defaults idiom.
                crate::cst::PairItem::Spread(s) => {
                    self.emit_expr_witness(s);
                    parts.push(HashPart::Spread { of: WitnessAttachment::Expr(node_to_span(s)), past: 0 });
                    continue;
                }
                crate::cst::PairItem::Dangling(_) => {
                    parts.push(HashPart::Open);
                    continue;
                }
            };
            let key = match &key_elem {
                crate::cst::Element::Word { text, .. } => text.to_string(),
                crate::cst::Element::Node(k) => match self.extract_key_text(*k) {
                    Some((key, false)) => key,
                    _ => {
                        parts.push(HashPart::Open);
                        continue;
                    }
                },
            };
            if let crate::cst::Element::Node(v) = value {
                self.emit_expr_witness(v);
            }
            parts.push(HashPart::Key(key, WitnessAttachment::Expr(self.element_value_span(&value))));
        }
        WitnessPayload::Composite(Box::new(Composite::Hash { parts, form }))
    }

    /// `(e1, e2, …)` in ARRAY context: the list its entries give, so
    /// `my ($x,$y) = @arr` can `element_at`.
    pub(super) fn list_literal_payload(
        &mut self,
        node: Node<'a>,
    ) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::witnesses::WitnessPayload;
        let mut flat: Vec<Node<'a>> = Vec::new();
        crate::cst::flatten_list(node, &mut flat);
        let named: Vec<Node<'a>> = flat.into_iter().filter(|n| n.is_named()).collect();
        let elems: Vec<_> = named.into_iter().map(|child| self.list_entry(child)).collect();
        (!elems.is_empty()).then_some(WitnessPayload::Tuple(elems))
    }

    /// One entry of a list written out: its value's witness, and how many
    /// values its syntax gives where nothing types it.
    pub(super) fn list_entry(&mut self, node: Node<'a>) -> crate::model::witnesses::ListEntry {
        self.emit_expr_witness(node);
        crate::model::witnesses::ListEntry {
            value: crate::model::witnesses::WitnessAttachment::Expr(node_to_span(node)),
            gives: self.entry_gives(node),
        }
    }

    /// [`crate::cst::entry_gives`], a builtin answered by its table row.
    pub(super) fn entry_gives(&self, node: Node<'a>) -> crate::model::file_analysis::EntryGives {
        use crate::model::builtins::{gives_one_value, is_builtin};
        use crate::model::file_analysis::EntryGives;
        let builtin = |call: Node<'a>| {
            if let Some(operand) = self.taken_element(call) {
                return Some(self.entry_gives(operand));
            }
            self.builtin_call_name(call).filter(|n| is_builtin(n)).map(|n| if gives_one_value(&n) { EntryGives::One } else { EntryGives::List })
        };
        crate::cst::entry_gives(node, &builtin)
    }

    /// An array literal positionally: `[1, 'x']` reads `Sequence([Numeric,
    /// String])`, so `->[N]` projects per index; an element nothing types is
    /// an unknown slot. A written literal keeps every slot, as a hash literal
    /// keeps every key: its cost is paid only when something reads it.
    pub(super) fn array_literal_payload(
        &mut self,
        node: Node<'a>,
    ) -> crate::model::witnesses::WitnessPayload {
        use crate::model::witnesses::{Composite, WitnessPayload};
        let mut flat: Vec<Node<'a>> = Vec::new();
        crate::cst::flatten_list(crate::cst::literal_body(node), &mut flat);
        let elems: Vec<Node<'a>> = flat.into_iter().filter(|n| n.is_named()).collect();
        // `[]` is the empty list: writes grow it, an escape opens it.
        if elems.is_empty() {
            return StatedType::tuple_of(Vec::new(), crate::model::file_analysis::ListForm::Ref).into();
        }
        let parts = elems.into_iter().map(|e| self.list_entry(e)).collect();
        WitnessPayload::Composite(Box::new(Composite::Array(parts)))
    }

    /// Is this constraint-constructor name actually imported here?
    ///
    /// The name gate itself is global: a plugin declares `Int` a constraint
    /// constructor and core has no idea which packages pulled it in. Without
    /// this, a user's own `sub Str` would type as a constraint anywhere —
    /// and the gate fires BEFORE local symbol lookup, so the user's sub does
    /// not even get to compete. Hand-curating a list of "names unlikely to
    /// collide" is the partial enumeration rule #10 warns about: it is
    /// always incomplete, and the failure is silent.
    ///
    /// Requiring the import costs nothing, because Type::Tiny constants MUST
    /// be imported to compile. `-all` / `:all` / bare `use` expand to the
    /// full vocabulary through the plugin's `on_use`, and house type
    /// libraries reach the same place via `SyntheticUse`.
    pub(super) fn constraint_name_imported(&self, name: &str, at: Point) -> bool {
        self.imports.binding(self.import_scope_at(at), name).is_some()
    }

    /// What a call to `name` reports about a reference: the `ref` builtin,
    /// or a plugin-declared `ref_tag_functions()` entry this file imported
    /// (by its local name) or names fully qualified.
    pub(super) fn ref_tag_fn(&self, name: &str, at: Point) -> Option<crate::model::file_analysis::RefTagFn> {
        use crate::model::conventions::is_ref_builtin;
        use crate::model::file_analysis::RefTagFn;
        if is_ref_builtin(name) {
            return Some(RefTagFn::Ref);
        }
        let (module, remote) = self.library_callee(name, at)?;
        self.ref_tag_functions
            .iter()
            .find(|f| f.module == module && f.name == remote)
            .map(|f| f.tag)
    }

    /// Whether a call to `name` asks if its operand reads as a number
    /// (`number_tests()`), gated as [`Self::ref_tag_fn`]'s are.
    pub(super) fn is_number_test(&self, name: &str, at: Point) -> bool {
        self.library_callee(name, at).is_some_and(|(module, remote)| self.plugins.number_tests().any(|t| t.module == module && t.name == remote))
    }

    /// The type check a call spelled `name` at `at` makes, read off the
    /// library function it names.
    pub(super) fn type_check_fn(&self, name: &str, at: Point) -> Option<plugin::TypeCheck> {
        let (module, remote) = self.library_callee(name, at)?;
        self.plugins.type_check(module, remote)
    }

    /// The library function a call spelled `name` at `at` names, as
    /// `(module, name in that module)`: the qualifier of a fully qualified
    /// spelling, else the import binding in scope here. A sub of the file's
    /// own is no library function, so it names none.
    pub(super) fn library_callee<'s>(&'s self, name: &'s str, at: Point) -> Option<(&'s str, &'s str)> {
        use crate::model::conventions::{split_qualified, PERL_SPELLINGS};
        match split_qualified(name, &PERL_SPELLINGS) {
            (Some(module), leaf) => Some((module, leaf)),
            (None, _) => self
                .imports
                .binding(self.import_scope_at(at), name)
                .map(|(i, sym)| (i.module_name(), sym.remote())),
        }
    }

    /// [`crate::cst::ref_tag_call`] with this file's ref-tag functions.
    pub(super) fn ref_tag_call(
        &self,
        node: Node<'a>,
    ) -> Option<(crate::model::file_analysis::RefTagFn, Node<'a>)> {
        let at = node.start_position();
        crate::cst::ref_tag_call(node, self.source, |n| self.ref_tag_fn(n, at))
    }

    /// What an element access through the reference `base` reads its part of:
    /// `base` itself, or where a string is a symbolic reference
    /// (`no strict 'refs'`), the container it names (`$n->{k}` is `${$n}{k}`).
    fn element_container(&mut self, base: Node<'a>) -> crate::model::witnesses::WitnessAttachment {
        use crate::model::witnesses::{ProjectionStep, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        self.emit_expr_witness(base);
        let read = WitnessAttachment::Expr(node_to_span(base));
        if !self.names_symbolically(base) {
            return read;
        }
        // The container stands between the reference and its subscript.
        let between = Span { start: base.end_position(), end: base.end_position() };
        let container = WitnessAttachment::Expr(between);
        if !self.has_expression_witness(between) {
            self.push_witness(Witness {
                attachment: container.clone(),
                source: WitnessSource::Builder("expression".into()),
                payload: WitnessPayload::Projected { base: read, step: ProjectionStep::Named },
                span: between,
            });
        }
        container
    }

    /// Whether a string at `base` stands for the container it names there.
    pub(super) fn names_symbolically(&self, base: Node<'a>) -> bool {
        use crate::model::file_analysis::{hint_in, LexicalHint};
        hint_in(&self.scopes, self.scope_of(base), base.start_position(), LexicalHint::SymbolicRefs)
    }

    /// The part of `of`, what `access` subscripts, at the value of a key the
    /// source does not write out (`$h{$k}`, `@h{$k, 'a'}`, `$a[$i]`).
    #[inline(never)]
    fn lookup_payload(
        &mut self,
        access: Node<'a>,
        of: crate::model::witnesses::WitnessAttachment,
        key: Node<'a>,
        by: LookupBy,
    ) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::witnesses::{Composite, WitnessAttachment, WitnessPayload};
        let of = self.container_read(access, of)?;
        self.emit_expr_witness(key);
        Some(WitnessPayload::Composite(Box::new(Composite::Lookup { of, key: WitnessAttachment::Expr(node_to_span(key)), by })))
    }

    /// `of`, what `access` subscripts, as an expression: a composite reads its
    /// parts where they stand, so a variable is read where `access` names it.
    fn container_read(&mut self, access: Node<'a>, of: crate::model::witnesses::WitnessAttachment) -> Option<crate::model::witnesses::WitnessAttachment> {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        if !matches!(of, WitnessAttachment::Variable { .. }) {
            return Some(of);
        }
        let span = node_to_span(crate::cst::element_base(access)?);
        if !self.has_expression_witness(span) {
            self.push_expression(access, span, WitnessPayload::Edge(of));
        }
        Some(WitnessAttachment::Expr(span))
    }

    pub(super) fn expr_payload(&mut self, node: Node<'a>) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::witnesses::{RefIdx, WitnessAttachment, WitnessPayload};
        // What a reference is, named for the variable it was asked of (a
        // comparison of it to a literal guards that variable), and, where
        // its string can name a class, an edge to the operand that says which.
        let at = node.start_position();
        if let Some((via, operand)) = crate::cst::ref_tag_operand(node, self.source, |n| self.ref_tag_fn(n, at)) {
            let subject = self.ref_tag_call(node)
                .and_then(|(_, operand)| crate::cst::canonical_var_name(operand, self.source));
            if let Some(subject) = &subject {
                // A guard on the tag meets the operand's value at the tag.
                let read = WitnessAttachment::Expr(node_to_span(operand));
                if self.bag.for_attachment(&read).is_empty() {
                    self.emit_expr_witness(operand);
                }
                self.ref_tag_sites.push((node_to_span(node), subject.clone(), via, node_to_span(operand)));
            }
            let of = match via.can_name_a_class() {
                true => {
                    let read = node_to_span(operand);
                    if self.bag.for_attachment(&WitnessAttachment::Expr(read)).is_empty() {
                        self.emit_expr_witness(operand);
                    }
                    self.bag.local(read)
                }
                false => None,
            };
            return Some(StatedType::ref_tag(subject, self.bag.local(node_to_span(node))?, via, of).into());
        }
        match node.kind_of() {
            // Closed-under-syntax — bake.
            // `a => 1` quotes `a`: the key is a string as `'a'` is.
            Kind::AutoquotedBareword => Some(StatedType::text(KnownText::word(node, self.source)?).into()),
            Kind::StringLiteral | Kind::InterpolatedStringLiteral => {
                Some(KnownText::quoted(node, self.source).map_or_else(StatedType::string, StatedType::text).into())
            }
            Kind::Number => Some(StatedType::number().into()),
            Kind::UndefExpression => Some(StatedType::null().into()),
            Kind::AnonymousHashExpression => {
                Some(self.hash_literal_payload(node, crate::model::file_analysis::ListForm::Ref))
            }
            // Drill expressions edge to their base with a projection step,
            // so `$config->{db}` resolves at QUERY time through whatever the
            // base materializes to — including an imported literal's
            // structural type the build-time chain pass can't see.
            Kind::HashElementExpression => {
                let key_node = node.field(Field::Key)?;
                let (key, is_dynamic) = self.extract_key_text(key_node)?;
                if is_dynamic {
                    let of = self.subscripted(node)?;
                    return self.lookup_payload(node, of, key_node, LookupBy::Key);
                }
                Some(WitnessPayload::Projected { base: self.subscripted(node)?, step: crate::model::witnesses::ProjectionStep::HashKey(key) })
            }
            // `$arr[N]` projects off `@arr` at the read's own point, so
            // `$_[N]` reads `@_`'s argument window as the shifts before it
            // left it.
            Kind::ArrayElementExpression => {
                let index_node = node.field(Field::Index)?;
                let Some(index) = crate::cst::constant_index(index_node, self.source) else {
                    let of = self.subscripted(node)?;
                    return self.lookup_payload(node, of, index_node, LookupBy::Index);
                };
                Some(WitnessPayload::Projected { base: self.subscripted(node)?, step: crate::model::witnesses::ProjectionStep::ArrayIndex(index) })
            }
            // `@a[0, 1]`, `@h{qw(a b)}`, `%h{'a'}`, `(LIST)[1]`.
            Kind::SliceExpression | Kind::KeyvalExpression => self.slice_payload(node),
            Kind::AnonymousSliceExpression => self.list_slice_payload(node),
            Kind::AnonymousArrayExpression => {
                Some(self.array_literal_payload(node))
            }
            // A paren list in value position (`return ($a, $b)`) is a
            // positional tuple — the list-assignment binder projects
            // `element_at(n)` off it (docs/adr/destructuring.md). Explicit
            // parens are their own node, so the same tuple arrives either
            // spelling; a group around ONE non-list value is transparent
            // and carries that value's type through an edge.
            Kind::ListExpression => self.list_literal_payload(node),
            Kind::ParenthesizedExpression => {
                let named: Vec<Node<'a>> = crate::cst::NodeExt::named(&node).collect();
                match named.as_slice() {
                    [only] if !only.is(Kind::ListExpression) => {
                        self.emit_expr_witness(*only);
                        Some(WitnessPayload::Edge(WitnessAttachment::Expr(node_to_span(*only))))
                    }
                    _ => self.list_literal_payload(node),
                }
            }
            Kind::QuotedRegexp => Some(StatedType::regexp().into()),
            // `qw(a b c)` is a list of its words, each a string.
            Kind::QuotedWordList => {
                let mut words = Vec::new();
                crate::cst::qw_word_spans(node, self.source, &mut words);
                Some(
                    StatedType::tuple_of(
                        words.into_iter().map(|(word, _)| Self::word_type(word)).collect(),
                        crate::model::file_analysis::ListForm::Values,
                    )
                    .into(),
                )
            }
            // `\%h` / `\@a` take a container's reference; only `\&name` is
            // code. A `\$x` or `\(...)` is a scalar ref nothing models:
            // TODO(scalar-references).
            Kind::RefgenExpression => match crate::cst::refgen_operand(node) {
                // Which sub a name holds here is known once the file is read,
                // what a folded name spells only as it is walked: the node
                // queues with its name.
                Some(crate::cst::RefgenOperand::Code) => {
                    if !self.declarations_settled {
                        if let Some(taken) = self.taken_sub(node) {
                            self.taken_subs.entry(node.id()).or_insert(taken);
                        }
                        return None;
                    }
                    Some(self.holding(self.coderef_return_edge_for(node)).into())
                }
                Some(op @ (crate::cst::RefgenOperand::Hash | crate::cst::RefgenOperand::Array)) => {
                    self.reference_payload(node, matches!(op, crate::cst::RefgenOperand::Hash))
                }
                _ => None,
            },
            _ if crate::cst::is_anonymous_callable(node) => {
                // Pre-create the (anon) Symbol so
                // `coderef_return_edge_for`'s anon-sub arm resolves
                // to `Symbol(sym_id)` instead of falling back to
                // the body-span edge. The walker's
                // `visit_anonymous_sub` runs LATER (descends into
                // the body after the assignment finishes pushing
                // its payload), so without this pre-step the TC for
                // the bound variable carries the stale Expr-span
                // edge and `ReturnExprReducer` never sees the call
                // site through Symbol-attached witnesses.
                let params = self.extract_params(node);
                self.ensure_anon_sub_symbol(node, &params);
                Some(self.holding(self.coderef_return_edge_for(node)).into())
            }
            // A bare `shift` or `pop` gives the end of `@_` it takes off, a
            // `use` that lists the word (`use fields 'shift'`) or not.
            _ if crate::cst::bare_list_end_taken(node, self.source).is_some() => Some(WitnessPayload::Projected {
                base: WitnessAttachment::Variable {
                    name: "@_".into(),
                    scope: self.scope_of(node),
                },
                step: crate::model::witnesses::ProjectionStep::ArrayIndex(crate::cst::bare_list_end_taken(node, self.source)?),
            }),
            Kind::Func1opCallExpression if self.sub_in_place_of_unary(node).is_some() => self.local_function_payload(node),

            // `shift @q` / `pop @q` gives the slot it takes off.
            Kind::Func1opCallExpression | Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression
                if self.list_end_take(node).is_some() =>
            {
                let (array, index) = self.list_end_take(node)?;
                self.emit_expr_witness(array);
                Some(WitnessPayload::Projected {
                    base: WitnessAttachment::Expr(node_to_span(array)),
                    step: crate::model::witnesses::ProjectionStep::ArrayIndex(index),
                })
            }
            // `splice @q, 0, 2` gives the slots it takes out.
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression | Kind::Func1opCallExpression
                if crate::cst::callee_word(node, self.source).is_some_and(crate::model::builtins::takes_a_run) =>
            {
                self.taken_run_payload(node)
            }
            // `delete $h{k}`, `delete @h{qw(a b)}`: what it takes out.
            Kind::Func1opCallExpression | Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression
                if self.taken_element(node).is_some() =>
            {
                let operand = self.taken_element(node)?;
                self.emit_expr_witness(operand);
                Some(WitnessPayload::Edge(WitnessAttachment::Expr(node_to_span(operand))))
            }
            // `scalar EXPR` is its operand read as one value.
            Kind::Func1opCallExpression | Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression
                if crate::cst::callee_word(node, self.source).is_some_and(crate::model::builtins::gives_operand_as_one_value) =>
            {
                let operand = crate::cst::argument_list(node)?;
                self.emit_expr_witness(operand);
                Some(self.slot_value(operand))
            }
            // A `do` block's value is its last statement's, read as
            // the demand on the block hands it down (`block_value_holder`).
            Kind::DoExpression => {
                let last = self.block_value(node)?;
                self.emit_expr_witness(last);
                Some(WitnessPayload::Edge(WitnessAttachment::Expr(node_to_span(last))))
            }
            Kind::EvalExpression => self.eval_payload(node),

            // `map` / `grep` / `sort` over a list, `keys` / `values` /
            // `each` / `reverse` over what they are given: a list made from
            // that one, at the read.
            Kind::MapGrepExpression | Kind::SortExpression => self.list_operator_payload(node),
            Kind::Func1opCallExpression | Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression
                if self.list_op_call(node).is_some() =>
            {
                self.list_op_call_payload(node)
            }

            Kind::BinaryExpression if self.is_list_building_operator(node) => self.list_building_payload(node),
            Kind::BinaryExpression if matches!(self.get_operator_text(node).as_deref(), Some("&" | "|" | "^")) => self.bitwise_payload(node),
            Kind::BinaryExpression
            | Kind::EqualityExpression
            | Kind::RelationalExpression
            | Kind::LogicalNotExpression
            | Kind::UnaryExpression
            | Kind::PostincExpression
            | Kind::PreincExpression
            | Kind::ReadlineExpression
            | Kind::CommandString
            | Kind::CommandHeredocToken
            | Kind::FileglobExpression
            | Kind::MatchRegexp
            | Kind::SubstitutionRegexp
            | Kind::TransliterationExpression
            | Kind::Func0opCallExpression
            | Kind::Func1opCallExpression => self
                .infer_expression_result_type(node)
                .map(|plain| self.operator_payload(node, plain)),

            // Variable — Edge to its Variable attachment. Registry
            // materialization routes through `query_variable_type`
            // (scope-walking + framework-aware fold). Arrays/hashes edge the
            // same way (sigil kept), so `my ($x,$y) = @arr` can chase `@arr`
            // to its `Sequence` and `element_at`.
            // `@$r`, `%{ $h->{k} }`, `$r->@*`: what the reference holds.
            Kind::Array | Kind::Hash | Kind::ArrayDerefExpression | Kind::HashDerefExpression
                if crate::cst::deref_operand_expr(node).is_some()
                    || matches!(node.kind_of(), Kind::ArrayDerefExpression | Kind::HashDerefExpression) =>
            {
                self.deref_payload(node)
            }
            Kind::Scalar | Kind::Array | Kind::Hash => {
                // `${name}` is `$name`.
                let name = crate::cst::canonical_var_name(node, self.source)?;
                Some(WitnessPayload::Edge(WitnessAttachment::Variable {
                    name,
                    // `expr_payload` re-runs post-walk (forward-ref recovery,
                    // nested-constraint param typing) when the live scope stack
                    // is gone; recover the scope from the node's position.
                    scope: self.scope_stack.last().copied()
                        .unwrap_or_else(|| self.scope_of(node)),
                }))
            }

            // Method call: an Edge to the call's `Expression(refidx)`,
            // whose `Invoke` the registry dispatches. A constructor's class
            // is what its dispatch answers (a `new` no class declares still
            // blesses into the class it dispatched on), never the build's.
            Kind::MethodCallExpression => {
                // `$obj->$m(…)`: whatever `$m` holds, run on `$obj`.
                if let Some(held) = crate::cst::dynamic_method_scalar(node) {
                    self.emit_expr_witness(held);
                    let receiver = node.field(Field::Invocant).map(|inv| {
                        self.emit_invocant_witness(inv);
                        WitnessAttachment::Expr(node_to_span(inv))
                    });
                    let args = self.extract_call_args(node);
                    return Some(WitnessPayload::Invoke {
                        callee: crate::model::witnesses::Callee::Held {
                            method: WitnessAttachment::Expr(node_to_span(held)),
                            writer: self.package_at_pos(node_to_span(node).start).map(Into::into),
                        },
                        receiver,
                        args: Some(self.call_operands(&args)),
                        demand: self.call_demand(node),
                    });
                }
                // A named method: the call's ref carries its `Invoke`.
                let idx = *self
                    .call_refs
                    .get(&node.id())?
                    .iter()
                    .find(|&&i| matches!(self.refs[i].kind, RefKind::MethodCall { .. }))?;
                Some(WitnessPayload::Edge(WitnessAttachment::Expression(RefIdx(
                    idx as u32,
                ))))
            }

            // Function / bareword / scoped-identifier call — an `Invoke`
            // of the local sub the name resolves to (plugin-synthesized
            // subs included: they push into `self.symbols` before
            // walk-time use) on the call's arguments. Failures (target not
            // yet in the symbol table) are recovered post-walk by
            // `resolve_forward_expr_witnesses`.
            // `bless $ref, $class` is a value of type `ClassName($class)`
            // — closed under syntax when the class resolves. Covers the
            // anonymous-ref forms (`return bless {}, $class`) that have no
            // variable to promote; the variable form is additionally
            // promoted via `visit_bless_call`'s TC. Honest-miss (fall
            // through) when the class isn't determinable.
            // `new Foo(...)` read as `Foo->new(...)`; a site only the index
            // decides holds the function reading too, once the callee it
            // would call is in the symbol table.
            Kind::AmbiguousFunctionCallExpression | Kind::FunctionCallExpression if self.indirect_reading(node).is_some() => {
                match self.indirect_reading(node)? {
                    super::visit_method::IndirectReading::Method(io) => self.indirect_method_payload(node, io),
                    super::visit_method::IndirectReading::Held(io, site) => {
                        let function = self.local_function_payload(node)?;
                        self.held_indirect_payload(node, io, site, function)
                    }
                }
            }

            // `defined &f` asks about the sub and runs nothing.
            Kind::FunctionCallExpression
                if crate::cst::sub_taken_by(self.syntax, node, self.source) == Some(crate::cst::SubTaker::Names) => None,

            // `$cb->(…)`, `&$cb(…)`: call whatever the operand holds.
            Kind::CoderefCallExpression | Kind::FunctionCallExpression if crate::cst::called_value(node).is_some() => {
                let operand = crate::cst::called_value(node)?;
                self.emit_expr_witness(operand);
                Some(WitnessPayload::Invoke {
                    callee: crate::model::witnesses::Callee::Value(WitnessAttachment::Expr(
                        node_to_span(operand),
                    )),
                    receiver: None,
                    args: Some(self.passed_to_sub(node)),
                    demand: self.call_demand(node),
                })
            }

            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression
                if self.is_bless_call(node) =>
            {
                let args = self.extract_call_args(node);
                self.blessed_payload(*args.first()?, args.get(1).copied())
            }

            Kind::FunctionCallExpression
            | Kind::AmbiguousFunctionCallExpression
            | Kind::Bareword => self.local_function_payload(node),


            // An assignment's value is the target's new value.
            // `||=`/`//=` never reach here — `emit_expr_witness` types them
            // as a short-circuit. `=` / `&&=` produce the RHS, unless
            // the target is an aggregate: a list assignment in scalar context
            // is a count, and the list type is `@flow`'s business.
            // TODO(falsy-part): `&&=` is the false old value ⊔ the RHS; it
            // types as the RHS until a value's false part has a type.
            Kind::AssignmentExpression => match crate::cst::assign_op(node)? {
                crate::cst::AssignOp::Plain | crate::cst::AssignOp::AndThen => {
                    let left = node.field(Field::Left)?;
                    if self.lhs_list_targets(left).is_some() || crate::cst::assigned_container(left).is_some() {
                        return None;
                    }
                    let rhs = node.field(Field::Right)?;
                    self.emit_expr_witness(rhs);
                    Some(self.slot_value(rhs))
                }
                crate::cst::AssignOp::Append | crate::cst::AssignOp::Repeat => Some(self.operator_payload(node, StatedType::string())),
                crate::cst::AssignOp::Numeric => Some(self.operator_payload(node, StatedType::number())),
                crate::cst::AssignOp::Bitwise => self.bitwise_payload(node),
                crate::cst::AssignOp::OrElse | crate::cst::AssignOp::DefinedOr => None,
            },

            // Ternary — Edge to its own Expr(span). The per-arm
            // `branch_arm`-source witnesses live on that attachment;
            // the registry's edge chase + BranchArmFold agree them.
            Kind::ConditionalExpression => Some(WitnessPayload::Edge(WitnessAttachment::Expr(
                node_to_span(node),
            ))),

            _ => None,
        }
    }

    /// What `node` gives: `plain`, or what an operand's class answers where
    /// it overloads the operator `node` applies.
    // TODO(overloads-left-out): `"$a $b"` runs `.`, `<$it>` runs `<>`, `-e $p`
    // runs `-X`, and `@$x` runs `@{}`: each is typed as the operator's own.
    // Rule: the first three are this payload with the named key; a deref asks
    // the class for the container it hands back.
    // TODO(postfix-old-value): `$n++` is typed as what it leaves in `$n`,
    // where Perl gives what `$n` held. Rule: the write holds the operator's
    // value and the expression the old one.
    fn operator_payload(&mut self, node: Node<'a>, plain: StatedType) -> crate::model::witnesses::WitnessPayload {
        use crate::model::conventions;
        use crate::model::witnesses::{Composite, WitnessAttachment, WitnessPayload};
        // `=~` and `!~` run their pattern; no class overloads them.
        if crate::cst::pattern_op(node, self.source).is_some() {
            return plain.into();
        }
        let op = self.get_operator_text(node);
        let (op, sides) = match node.kind_of() {
            Kind::PostincExpression | Kind::PreincExpression => (op, [node.field(Field::Operand), None]),
            Kind::UnaryExpression => (op.map(|op| if op == "-" { conventions::NEGATION.into() } else { op }), [node.field(Field::Operand), None]),
            Kind::LogicalNotExpression => (Some("!".into()), [node.field(Field::Operand), None]),
            Kind::BinaryExpression | Kind::EqualityExpression | Kind::RelationalExpression | Kind::AssignmentExpression => {
                (op, [node.field(Field::Left), node.field(Field::Right)])
            }
            Kind::Func1opCallExpression | Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
                let mut args = self.extract_call_args(node).into_iter();
                let name = crate::cst::callee_word(node, self.source).and_then(conventions::overloaded_builtin);
                (name.map(str::to_string), [args.next(), args.next()])
            }
            _ => return plain.into(),
        };
        let Some(op) = op else { return plain.into() };
        let literal = |side: &Option<Node<'a>>| side.is_none_or(|n| matches!(n.kind_of(), Kind::Number | Kind::StringLiteral | Kind::InterpolatedStringLiteral));
        if sides.iter().all(literal) {
            return plain.into();
        }
        let [left, right] = sides.map(|side| {
            let side = side?;
            self.emit_expr_witness(side);
            Some(WitnessAttachment::Expr(node_to_span(side)))
        });
        WitnessPayload::Composite(Box::new(Composite::operator(&op, left, right, plain)))
    }

    /// A bitwise operator's value: a string over two strings, else a number,
    /// or what an operand's class overloads it with.
    fn bitwise_payload(&mut self, node: Node<'a>) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::witnesses::{Composite, WitnessAttachment, WitnessPayload};
        let (left, right) = (node.field(Field::Left)?, node.field(Field::Right)?);
        self.emit_expr_witness(left);
        self.emit_expr_witness(right);
        Some(WitnessPayload::Composite(Box::new(Composite::Bitwise {
            op: self.get_operator_text(node)?.into(),
            left: WitnessAttachment::Expr(node_to_span(left)),
            right: WitnessAttachment::Expr(node_to_span(right)),
        })))
    }

    /// A `shift` call or `$_[N]` positional read — a PARAMETER pull. The
    /// `||`/`//` fold treats these LHSes as the param-default idiom (the
    /// value is the unknown parameter, not the fallback literal's type).
    pub(super) fn is_param_pull(&self, node: Node<'a>) -> bool {
        self.is_shift_call(node) || crate::cst::arg_slot_index(node, self.source).is_some()
    }

    /// The receiver operand of a method call: `Expr(invocant)` typed as the
    /// invocant SLOT reads it. A bareword names a class unless a sub of that
    /// name answers (`app->routes`), so the class lands first and the sub's
    /// edge after it, winning only when it resolves. A scalar const-folded
    /// to one class string reads as that class whatever the variable holds,
    /// so its class lands last.
    pub(super) fn emit_invocant_witness(&mut self, inv: Node<'a>) {
        let span = node_to_span(inv);
        let text = inv.utf8_text(self.source).unwrap_or("");
        match inv.kind_of() {
            Kind::Bareword | Kind::Package => {
                self.push_invocant_class(span, text.to_string());
                self.receiver_words.insert(inv.id());
                self.emit_expr_witness(inv);
            }
            Kind::Scalar => {
                self.emit_expr_witness(inv);
                let key = crate::cst::canonical_var_name(inv, self.source);
                if let Some([class]) = self.resolve_constant_strings(key.as_deref().unwrap_or(text), inv).as_deref() {
                    self.push_invocant_class(span, class.to_string());
                }
            }
            _ => {
                self.emit_expr_witness(inv);
                // `'Far'->new` calls on the class it spells.
                if let Some(class) = crate::cst::KnownText::quoted(inv, self.source) {
                    self.push_invocant_class(span, class.to_string());
                }
            }
        }
    }

    /// The class a piece of source names or makes an object of: that class
    /// and none below it. A plugin's text says what some call returns, which
    /// may be an object of a child (`$c->app` is the user's own app).
    pub(super) fn class_named(&self, class: impl Into<String>) -> StatedType {
        match self.written_by_plugins {
            true => StatedType::class(class),
            false => StatedType::exactly(class),
        }
    }

    /// The receiver at `span` is the class `class` itself.
    pub(super) fn push_invocant_class(&mut self, span: Span, class: String) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessSource};
        let w = Witness {
            attachment: WitnessAttachment::Expr(span),
            source: WitnessSource::Builder("invocant_class".into()),
            payload: self.class_named(class).into(),
            span,
        };
        if !self.bag.for_attachment(&w.attachment).iter().any(|o| o.payload == w.payload && o.source == w.source) {
            self.push_witness(w);
        }
    }

    /// The argument operands of a call, each an `Expr` the walk types now.
    /// Grouping parens are peeled; an aggregate flattens into any number of
    /// values, so it is a `Spread`, and any other operand whose syntax can
    /// give a list is measured by its value (`MayGiveList`).
    pub(super) fn call_operands(&mut self, args: &[Node<'a>]) -> Vec<crate::model::witnesses::CallArg> {
        use crate::model::witnesses::{CallArg, WitnessAttachment};
        let flat = self.flat_call_args(args.to_vec());
        flat.into_iter()
            .map(|a| {
                self.emit_expr_witness(a);
                let att = WitnessAttachment::Expr(node_to_span(a));
                let window = crate::cst::names_arg_array(a, self.source).then(|| self.sub_scope_of(a)).flatten();
                if let Some(scope) = window {
                    CallArg::Window { value: att, scope }
                } else if crate::cst::is_flattening(a) {
                    CallArg::Spread(att)
                } else {
                    match self.entry_gives(a) {
                        crate::model::file_analysis::EntryGives::One => CallArg::One(att),
                        gives => CallArg::MayGiveList(crate::model::witnesses::ListEntry { value: att, gives }),
                    }
                }
            })
            .collect()
    }

    /// What a call passes its sub: its operands, or for `&f;` the
    /// caller's own `@_` as it stands at the call.
    pub(super) fn passed_to_sub(&mut self, call: Node<'a>) -> Vec<crate::model::witnesses::CallArg> {
        use crate::model::witnesses::{CallArg, WitnessAttachment};
        if !crate::cst::hands_args_on(self.syntax, call, self.source) {
            let args = self.extract_call_args(call);
            return self.call_operands(&args);
        }
        vec![match self.sub_scope_of(call) {
            Some(scope) => CallArg::Window {
                value: WitnessAttachment::Place(Box::new(Place::variable(crate::model::file_analysis::Binding::Arguments(scope)))),
                scope,
            },
            None => CallArg::Spread(WitnessAttachment::Variable { name: "@_".into(), scope: self.scope_of(call) }),
        }]
    }

    /// Emit the `Expr(span)` witnesses for `node` and (recursively)
    /// its sub-arms. For a non-ternary node: one witness on
    /// `Expr(span)` with the node's `expr_payload` (literal type, or
    /// Edge to Variable/Symbol/Expression). For a ternary: one
    /// `Edge(Expr(arm_span))` per arm on `BranchArm(span)`, a single
    /// `Edge(BranchArm(span))` on `Expr(span)` (so the expression
    /// resolves to `BranchArmFold`'s agreed answer), plus a recursive
    /// call per arm so each arm's own `Expr(span)` is populated.
    /// Idempotent on span — multiple callers (return arm + chain typing
    /// + RHS-of-assignment) firing against the same node produce
    /// duplicate witnesses but don't change query answers, since the
    /// latest-wins reducers fold them all the same way.
    /// How deep expression-shape typing will nest before it degrades.
    ///
    /// Typing a compound expression is inherently post-order — `[[1]]` cannot
    /// name its `Sequence` until the inner literal has one — so this recursion
    /// is not queueable the way the CST walk is. It is bounded instead. Past
    /// the bound `expr_payload` declines, and the enclosing shape takes the
    /// path it already takes for an element it cannot type: `Sequence`
    /// degrades to plain `ArrayRef`/`HashRef`.
    ///
    /// The file still gets a REAL analysis — symbols, refs and scopes are the
    /// walk's output and are unaffected; only the type attached to one
    /// pathologically-nested literal coarsens. 64 is far above any nesting a
    /// reader could follow (the deepest CST in 138,806 CPAN files is 247
    /// levels *total*), and a `Sequence` nested deeper than this describes
    /// nothing a consumer can use.
    pub(super) const MAX_EXPR_TYPE_DEPTH: usize = 64;

    /// Publish one UNDEF arm on the sub's return-arm attachment.
    ///
    /// Carries no rvalue type — `undef`, a bare `return;`, and the empty list
    /// `()` (which coerces to undef in scalar context) have nothing to point
    /// an edge at — so it is a Fact. Both ways out of a sub, the explicit
    /// `return` and the fallthrough tail, spell it through here.
    pub(super) fn push_return_undef_arm(
        &mut self,
        sym_id: SymbolId,
        span: Span,
        spelling: crate::model::witnesses::tags::UndefArm,
        runs: ArmRuns<'a>,
    ) {
        use crate::model::witnesses::{
            tags, Witness, WitnessPayload, WitnessSource,
        };
        let attachment = self.return_arms(sym_id, runs.tested, span);
        self.push_witness(Witness {
            attachment,
            source: WitnessSource::Builder(tags::FACT_UNDEF_ARM.into()),
            payload: runs.guard(WitnessPayload::Fact {
                family: tags::FACT_UNDEF_ARM.into(),
                key: String::new(),
                value: spelling.as_fact_value(),
            }),
            span,
        });
    }

    /// Publish one VALUE arm on the sub's return-arm attachment: the edge to
    /// its type, and the census Fact that records the arm existed.
    ///
    /// Both, always, from one place. The edge is what types the arm; the Fact
    /// is what proves it was there, because the registry resolves edges into
    /// materialized witnesses BEFORE a reducer sees the list, so an arm whose
    /// expression never types is indistinguishable from an arm that never
    /// existed. The all-undef verdict turns on exactly that distinction.
    pub(super) fn push_return_value_arm(&mut self, sym_id: SymbolId, span: Span, runs: ArmRuns<'a>) {
        self.push_return_arm(sym_id, span, crate::model::witnesses::WitnessPayload::Edge(crate::model::witnesses::WitnessAttachment::Expr(span)), runs);
    }

    /// An arm of the sub that hands back `value`.
    pub(super) fn push_return_arm(&mut self, sym_id: SymbolId, span: Span, value: crate::model::witnesses::WitnessPayload, runs: ArmRuns<'a>) {
        let attachment = self.return_arms(sym_id, runs.tested, span);
        self.push_arm_of(attachment, span, value, runs);
    }

    /// One way out on `attachment`, a sub's ways out or those under a count.
    fn push_arm_of(&mut self, attachment: crate::model::witnesses::WitnessAttachment, span: Span, value: crate::model::witnesses::WitnessPayload, runs: ArmRuns<'a>) {
        use crate::model::witnesses::{tags, FactValue, Witness, WitnessPayload, WitnessSource};
        self.push_witness(Witness {
            attachment: attachment.clone(),
            source: WitnessSource::Builder("return_arm".into()),
            payload: runs.guard(value),
            span,
        });
        self.push_witness(Witness {
            attachment,
            source: WitnessSource::Builder(tags::FACT_VALUE_ARM.into()),
            payload: runs.guard(WitnessPayload::Fact {
                family: tags::FACT_VALUE_ARM.into(),
                key: String::new(),
                value: FactValue::Bool(true),
            }),
            span,
        });
    }

    /// Where a way out of `sym_id` that runs under `tested` goes: with the
    /// others under that outcome, which are together one way out under the
    /// outcome around it, up to the sub's own ways out. So a way out names
    /// the nearest test alone, however many it stands behind.
    ///
    /// Each set is linked into the one around it once, at its first arm, and
    /// the sub's onto `Symbol(sub)`: a copy per arm would point at the same
    /// set and re-enter it on every query of the sub's return.
    fn return_arms(&mut self, sym_id: SymbolId, tested: Option<super::demand::TestedOutcome<'a>>, span: Span) -> crate::model::witnesses::WitnessAttachment {
        use crate::model::witnesses::{tags, FactValue, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let set = |tested: Option<super::demand::TestedOutcome<'a>>| match tested {
            Some(c) => WitnessAttachment::ReturnArmsUnder { sub: sym_id, cond: node_to_span(c.cond), holds: c.holds },
            None => WitnessAttachment::SymbolReturnArm(sym_id),
        };
        let own = set(tested);
        let mut linked = !self.bag.for_attachment(&own).is_empty();
        let mut next = tested;
        while let Some(outcome) = next.filter(|_| !linked) {
            let arms = set(next);
            let at = node_to_span(outcome.cond);
            let ways = self.value_tests(outcome.cond, outcome.holds);
            next = self.tested_at(outcome.cond);
            let around = set(next);
            linked = !self.bag.for_attachment(&around).is_empty();
            for (source, payload) in [
                ("return_arm", WitnessPayload::Edge(arms)),
                (tags::FACT_VALUE_ARM, WitnessPayload::Fact { family: tags::FACT_VALUE_ARM.into(), key: String::new(), value: FactValue::Bool(true) }),
            ] {
                for tests in &ways {
                    self.push_witness(Witness {
                        attachment: around.clone(),
                        source: WitnessSource::Builder(source.into()),
                        payload: payload.clone().under(tests.clone()),
                        span: at,
                    });
                }
            }
        }
        if linked {
            return own;
        }
        let symbol = WitnessAttachment::Symbol(sym_id);
        let arms = set(None);
        if !self.bag.iter_attachment(&symbol).any(|w| matches!(&w.payload, WitnessPayload::Edge(t) if *t == arms)) {
            self.push_witness(Witness {
                attachment: symbol,
                source: WitnessSource::Builder("return_arm_chain".into()),
                payload: WitnessPayload::Edge(arms),
                span,
            });
        }
        own
    }

    /// A local jump (`return`, `next`, `goto`): evaluation leaves to a
    /// target the control structure names, so it ends no way the effect
    /// lane counts. The empty set, on the expression itself
    /// (`docs/adr/cfg-tier.md` §Effects).
    pub(super) fn push_leave_effect(&mut self, node: Node<'a>) {
        use crate::model::witnesses::{Effect, Ends, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let span = node_to_span(node);
        self.push_witness(Witness {
            attachment: WitnessAttachment::Expr(span),
            source: WitnessSource::Builder("leave".into()),
            payload: WitnessPayload::Effect(Effect::Ends(Ends::empty())),
            span,
        });
    }

    /// A call to a builtin the language says ends a fixed way (`die`
    /// unwinds, `exit` leaves): the call states it on itself. A builtin is
    /// no sub, so no `Invoke` reaches it; the table is its one home.
    pub(super) fn push_builtin_ends(&mut self, node: Node<'a>) {
        use crate::model::witnesses::{Effect, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let Some(ends) = self.builtin_ends_at(node) else { return };
        let span = node_to_span(node);
        self.push_witness(Witness {
            attachment: WitnessAttachment::Expr(span),
            source: WitnessSource::Builder("builtin_ends".into()),
            payload: WitnessPayload::Effect(Effect::Ends(ends)),
            span,
        });
    }

    /// How `node` ends, where it calls a builtin the language says ends a
    /// fixed way.
    pub(super) fn builtin_ends_at(&self, node: Node<'a>) -> Option<crate::model::witnesses::Ends> {
        let name = match node.kind_of() {
            Kind::Func1opCallExpression | Kind::Func0opCallExpression | Kind::Function => self.builtin_call_name(node),
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => self.forward_callee_name(node),
            _ => None,
        };
        name.as_deref().and_then(crate::model::builtins::builtin_ends)
    }

    /// The builtin a bare-word call (`die;`, `exit 1`) names: its operator
    /// token, which the grammar gives no field.
    // The payload arms below keep their bodies out of `expr_payload`: a
    // nested literal recurses through it `MAX_EXPR_TYPE_DEPTH` deep, so its
    // frame is paid that many times over.

    #[inline(never)]
    fn deref_payload(&mut self, node: Node<'a>) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let operand = match node.kind_of() {
            Kind::ArrayDerefExpression | Kind::HashDerefExpression => node.elements().next()?,
            _ => crate::cst::deref_operand_expr(node)?,
        };
        self.emit_expr_witness(operand);
        Some(WitnessPayload::Projected {
            base: WitnessAttachment::Expr(node_to_span(operand)),
            step: crate::model::witnesses::ProjectionStep::Deref {
                hash: matches!(node.kind_of(), Kind::Hash | Kind::HashDerefExpression),
            },
        })
    }

    /// `\@a` / `\%h`: the container the operand reads, by reference.
    #[inline(never)]
    fn reference_payload(&mut self, node: Node<'a>, hash: bool) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let operand = node.elements().next()?;
        let operand = if operand.is(Kind::VariableDeclaration) {
            // `\my @z` hands on the container it declares.
            let var = operand.field(Field::Variable)?;
            if let Ok(text) = var.utf8_text(self.source) {
                // A call a pass emits after the walk has no scope stack.
                let at = var.start_position();
                let scope = self.scope_stack.last().copied().unwrap_or_else(|| self.scope_of(var));
                if self.first_escape_of(self.binding_key_in(text, at, scope), var) {
                    self.record_escape_write(text.to_string(), var);
                }
            }
            var
        } else {
            operand
        };
        self.emit_expr_witness(operand);
        Some(WitnessPayload::Composite(Box::new(crate::model::witnesses::Composite::Reference {
            of: WitnessAttachment::Expr(self.witness_span(operand)),
            hash,
        })))
    }

    /// What a `grep` block hands on of the element it is given: `$_` as its
    /// test left it, where the test held (`grep { $_->isa('A') } @l` is a
    /// list of `A`s). Laid in the block's scope, once the block is walked.
    pub(super) fn keep_passed_element(&mut self, block: Node<'a>) {
        use crate::model::witnesses::{Composite, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let Some(call) = self.syntax.parent(block).filter(|c| c.field(Field::Callback) == Some(block)) else { return };
        let Some(test) = crate::cst::grep_test(call) else { return };
        let kept = crate::cst::pass_end(self.syntax, block);
        self.narrow_kept(test, Span { start: test.end_position(), end: kept.end });
        let topic = self.binding_key_in(crate::model::conventions::TOPIC_VARIABLE, kept.start, self.current_scope());
        let element = Span { start: kept.start, end: kept.start };
        for (at, payload) in [
            (element, WitnessPayload::Edge(WitnessAttachment::Place(Box::new(crate::model::file_analysis::Place::variable(topic))))),
            (
                kept,
                WitnessPayload::Composite(Box::new(Composite::Each {
                    key: None,
                    value: WitnessAttachment::Expr(element),
                    form: crate::model::file_analysis::ListForm::Values,
                })),
            ),
        ] {
            self.push_witness(Witness { attachment: WitnessAttachment::Expr(at), source: WitnessSource::Builder("iteration".into()), payload, span: at });
        }
    }

    #[inline(never)]
    fn list_operator_payload(&mut self, node: Node<'a>) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::file_analysis::ListOp;
        use crate::model::witnesses::{ListEntry, WitnessAttachment, WitnessPayload};
        let source = self.list_entry(node.field(Field::List)?);
        let mut op = match node.kind_of() {
            Kind::SortExpression => ListOp::Sort,
            _ => match node.child(0)?.utf8_text(self.source).ok()? {
                "map" => ListOp::Map,
                _ => ListOp::Grep,
            },
        };
        let pass = match op {
            ListOp::Map => {
                let pass = crate::cst::map_pass_value(node)?;
                // The value is typed inside the pass, where `$_` is bound
                // (`bind_callback_topics`, `queue_pass`).
                Some(ListEntry { value: WitnessAttachment::Expr(node_to_span(pass)), gives: self.entry_gives(pass) })
            }
            // A `grep` is the `map` that gives its element where the block
            // holds, and nothing where it does not.
            ListOp::Grep if crate::cst::grep_test(node).is_some() => {
                op = ListOp::Map;
                let kept = crate::cst::pass_end(self.syntax, node.field(Field::Callback)?);
                Some(ListEntry { value: WitnessAttachment::Expr(kept), gives: crate::model::file_analysis::EntryGives::List })
            }
            _ => None,
        };
        Some(WitnessPayload::Composite(Box::new(crate::model::witnesses::Composite::Transform {
            source,
            op,
            pass,
        })))
    }

    /// `A .. B` or `(LIST) x N` where a list is wanted.
    #[inline(never)]
    fn is_list_building_operator(&self, node: Node<'a>) -> bool {
        use crate::model::witnesses::{CallDemand, SiteDemand};
        if self.call_demand(node) == Some(SiteDemand::Is(CallDemand::Scalar)) {
            return false;
        }
        crate::cst::makes_a_list(node)
    }

    #[inline(never)]
    fn list_building_payload(&mut self, node: Node<'a>) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::witnesses::{Composite, WitnessPayload};
        if self.get_operator_text(node).as_deref() != Some("x") {
            return Some(self.range_list(node).into());
        }
        let source = self.list_entry(node.field(Field::Left)?);
        let times = node.field(Field::Right).and_then(|n| self.literal_count(n));
        Some(WitnessPayload::Composite(Box::new(Composite::Transform {
            source,
            op: crate::model::file_analysis::ListOp::Repeat(times),
            pass: None,
        })))
    }

    /// A whole number written in the source (`3`, `1_000`), as a count.
    fn literal_count(&self, node: Node<'a>) -> Option<u32> {
        if !node.is(Kind::Number) {
            return None;
        }
        node.utf8_text(self.source).ok()?.replace('_', "").parse().ok()
    }

    /// `A .. B` in a list: one value per step from `A` to `B`. Its length
    /// is computed where both ends are written whole numbers, up to the
    /// cap a computed list keeps by position; otherwise it is unknown. Two
    /// string literals count through strings; anything else is a number.
    fn range_list(&self, node: Node<'a>) -> StatedType {
        use crate::model::file_analysis::{ListForm, COMPUTED_SLOTS};
        let ends = (node.field(Field::Left), node.field(Field::Right));
        let strings = |n: Option<Node<'a>>| n.is_some_and(|n| matches!(n.kind_of(), Kind::StringLiteral | Kind::InterpolatedStringLiteral));
        let one = if strings(ends.0) && strings(ends.1) { StatedType::string() } else { StatedType::number() };
        let count = |n: Option<Node<'a>>| n.and_then(|n| self.literal_count(n)).map(i64::from);
        match (count(ends.0), count(ends.1)) {
            (Some(lo), Some(hi)) if (hi - lo + 1).max(0) as usize <= COMPUTED_SLOTS => {
                StatedType::tuple_of(vec![one; (hi - lo + 1).max(0) as usize], ListForm::Values)
            }
            _ => StatedType::list_of(one, ListForm::Values),
        }
    }

    #[inline(never)]
    fn list_op_call_payload(&mut self, node: Node<'a>) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::witnesses::WitnessPayload;
        let (op, operand) = self.list_op_call(node)?;
        let source = self.list_entry(operand);
        Some(WitnessPayload::Composite(Box::new(crate::model::witnesses::Composite::Transform {
            source,
            op,
            pass: None,
        })))
    }

    /// Where a read of the reference `node` hands on is asked when it is
    /// (part of) the value a store through the same variable writes: past that
    /// store. The value handed on is the very place written, which holds the
    /// write by the time anything reads through it (`$n->{tail} = $n` is a
    /// recursion). What the place holds is read where it stands instead, before
    /// the store (`$h->{l} = [ @{$h->{l}}, 1 ]`, `push @$r, @$r`).
    pub(super) fn handed_on_past(&self, node: Node<'a>) -> Option<Span> {
        let hands_on_reference = match node.kind_of() {
            Kind::Scalar => self.reads_the_reference(node),
            // `\@a` hands on the array itself, not what it holds.
            Kind::Array | Kind::Hash => self.syntax.parent(node).is_some_and(|up| up.is(Kind::RefgenExpression)),
            _ => false,
        };
        if !hands_on_reference {
            return None;
        }
        let name = self.read_root(node).and_then(|r| self.root_name(r))?;
        self.part_write_around(node, &name)
    }

    /// The outermost part write or edit through `name` that `node` is
    /// evaluated for: one inside another runs before both store. Code a
    /// callable around `node` holds runs when called, past the store, and a
    /// sub handed `node` runs before it.
    fn part_write_around(&self, node: Node<'a>, name: &str) -> Option<Span> {
        let around = self.part_writes_around(node);
        let mut at = around.as_ref();
        while let Some(w) = at {
            if w.name == name {
                return Some(w.span);
            }
            at = w.outer.as_ref();
        }
        None
    }

    /// The part writes and edits `node` is evaluated for, the outermost
    /// through each name.
    fn part_writes_around(&self, node: Node<'a>) -> Option<std::rc::Rc<PartWrite>> {
        // A whole reassignment resets the variable where it lands, after its
        // right-hand side, so only a part write needs this.
        let part = |l: Node<'a>| matches!(l.kind_of(), Kind::HashElementExpression | Kind::ArrayElementExpression | Kind::SliceExpression);
        let stops = |up: crate::cst::SyntaxNode<'_, 'a>| crate::cst::is_callable_boundary(up.kind_of());
        self.written_around.from(self.syntax.lift(node)?, stops, |below, outer| {
            let Some(up) = below.up().filter(|up| !stops(*up)).map(|up| up.ts()) else { return None };
            // A sub reads what it is handed while it runs, and it runs before
            // a store around its call. A builtin hands it on (`bless $n, 'C'`).
            let runs_a_sub = crate::cst::ARGUMENT_TAKERS.iter().any(|k| up.is(*k))
                && (matches!(up.kind_of(), Kind::MethodCallExpression | Kind::CoderefCallExpression)
                    || !self.builtin_call_name(up).is_some_and(|name| crate::model::builtins::is_builtin(&name)));
            let outer = outer.flatten().filter(|_| !runs_a_sub);
            let below = below.ts();
            let written: Vec<Node<'a>> = match up.is(Kind::AssignmentExpression) {
                true if up.field(Field::Right) == Some(below) => {
                    let left = up.field(Field::Left);
                    let targets = left.map(|l| if crate::cst::is_list_literal(l) { crate::cst::list_elements(l) } else { vec![l] });
                    targets.into_iter().flatten().map(crate::cst::localized_target).filter(|l| part(*l)).collect()
                }
                true => Vec::new(),
                false => self.first_handed(up).filter(|(_, name)| crate::model::builtins::modifies_its_array_argument(name)).map(|(first, _)| first).into_iter().collect(),
            };
            let names = written.into_iter().filter_map(|l| self.read_root(l)).filter_map(|r| self.root_name(r));
            names.fold(outer, |outer, name| {
                let mut known = outer.as_ref();
                while let Some(w) = known {
                    if w.name == name {
                        return outer;
                    }
                    known = w.outer.as_ref();
                }
                Some(std::rc::Rc::new(PartWrite { name, span: node_to_span(up), outer }))
            })
        })
    }

    /// The variable a part write or an edit of `node` goes through: the
    /// base under its element and deref steps.
    fn read_root(&self, node: Node<'a>) -> Option<Node<'a>> {
        let mut n = node;
        loop {
            n = match n.kind_of() {
                Kind::HashElementExpression | Kind::ArrayElementExpression | Kind::SliceExpression => crate::cst::element_base(n)?,
                _ => match crate::cst::deref_operand_expr(n) {
                    Some(operand) => operand,
                    None => return self.root_name(n).map(|_| n),
                },
            }
        }
    }

    /// The variable `node` names when it is one read as itself: `$x`, or a
    /// named container (`@a`, `%h`, the `@a` of `$a[0]`).
    fn root_name(&self, node: Node<'a>) -> Option<String> {
        match node.kind_of() {
            Kind::Scalar | Kind::Array | Kind::Hash if crate::cst::deref_operand(node).is_none() => crate::cst::canonical_var_name(node, self.source),
            Kind::ContainerVariable => crate::cst::canonical_container_name(self.syntax, node, self.source),
            _ => None,
        }
    }

    /// Whether a read of scalar `node` hands on the reference it holds, not
    /// what it refers to: no element, deref or method call reads through it.
    fn reads_the_reference(&self, node: Node<'a>) -> bool {
        let invocant = self.syntax.parent(node).is_some_and(|up| up.is(Kind::MethodCallExpression) && up.field(Field::Invocant) == Some(node));
        !(invocant || crate::cst::is_element_access_base(self.syntax, node) || crate::cst::deref_of(self.syntax, node).is_some())
    }

    /// What an element or a slice reads its parts of: the variable it names
    /// (`$h{k}` is of `%h`), or what the reference it goes through holds.
    fn subscripted(&mut self, access: Node<'a>) -> Option<crate::model::witnesses::WitnessAttachment> {
        let base = crate::cst::element_base(access)?;
        if crate::cst::element_deref_base(access).is_some() {
            return Some(self.element_container(base));
        }
        if let Some(reference) = crate::cst::deref_operand_expr(base) {
            return Some(self.element_container(reference));
        }
        Some(crate::model::witnesses::WitnessAttachment::Variable {
            name: crate::cst::canonical_container_name(self.syntax, base, self.source)?,
            scope: self.scope_stack.last().copied().unwrap_or_else(|| self.scope_of(access)),
        })
    }

    /// `@a[0, 1]`, `@h{qw(a b)}`: the list of the elements it names, one
    /// entry per key, each the read `$a[0]` makes. `%h{qw(a b)}` is those
    /// keys with their values.
    #[inline(never)]
    fn slice_payload(&mut self, slice: Node<'a>) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::cst::{SliceKey, SliceSlots};
        use crate::model::file_analysis::ListForm;
        use crate::model::witnesses::{Composite, HashPart, ProjectionStep, WitnessPayload};
        let of = self.subscripted(slice)?;
        let slots = crate::cst::slice_slots(slice, self.source);
        if slice.is(Kind::KeyvalExpression) {
            let mut parts = Vec::new();
            let mut pair = |b: &mut Self, name: Option<(String, ProjectionStep, Span)>| {
                parts.push(match name {
                    Some((key, step, at)) => HashPart::Key(key, b.picked_part(slice, at, WitnessPayload::Projected { base: of.clone(), step })),
                    None => HashPart::Open,
                });
            };
            match slots {
                SliceSlots::Hash(keys) => keys.into_iter().for_each(|k| match k {
                    SliceKey::Named(key, at) => pair(self, Some((key.clone(), ProjectionStep::HashKey(key), at))),
                    SliceKey::Computed(_) => pair(self, None),
                }),
                SliceSlots::Array(at) => at.into_iter().for_each(|k| match k {
                    SliceKey::Named(i, at) => pair(self, Some((i.to_string(), ProjectionStep::ArrayIndex(i), at))),
                    SliceKey::Computed(_) => pair(self, None),
                }),
            }
            return Some(WitnessPayload::Composite(Box::new(Composite::Hash { parts, form: ListForm::Values })));
        }
        if crate::cst::picks_one(slice) {
            return self.picked_one(slice, of, slots);
        }
        Some(WitnessPayload::Tuple(self.picked_entries(slice, of, slots)))
    }

    /// `(LIST)[0, 1]`: the positions it names of the list, one entry per
    /// index; no values at all where the list has none.
    #[inline(never)]
    fn list_slice_payload(&mut self, slice: Node<'a>) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::file_analysis::{EntryGives, ListForm, ListOp};
        use crate::model::witnesses::{Composite, ListEntry, WitnessAttachment, WitnessPayload};
        let subscript = crate::cst::slice_subscript(slice)?;
        let Some(list) = slice.field(Field::List) else {
            return Some(StatedType::tuple_of(Vec::new(), ListForm::Values).into());
        };
        // The list as it is laid out for the subscript stands between the
        // two: the node alone may be one value (`(f())[0]`).
        let laid_out = Span { start: list.end_position(), end: list.end_position() };
        if !self.has_expression_witness(laid_out) {
            let entries = crate::cst::list_elements_or_self(list).into_iter().map(|e| self.list_entry(e)).collect();
            self.push_expression(slice, laid_out, WitnessPayload::Tuple(entries));
        }
        let of = WitnessAttachment::Expr(laid_out);
        let slots = crate::cst::slice_slots(slice, self.source);
        if crate::cst::picks_one(slice) {
            return self.picked_one(slice, of, slots);
        }
        let picked = Span { start: laid_out.end, end: subscript.end_position() };
        if !self.has_expression_witness(picked) {
            let entries = self.picked_entries(slice, of.clone(), slots);
            self.push_expression(slice, picked, WitnessPayload::Tuple(entries));
        }
        Some(WitnessPayload::Composite(Box::new(Composite::Transform {
            source: ListEntry { value: of, gives: EntryGives::List },
            op: ListOp::IfAny,
            pass: Some(ListEntry { value: WitnessAttachment::Expr(picked), gives: EntryGives::List }),
        })))
    }

    /// The element of `of` a slice by one key is.
    fn picked_one(&mut self, slice: Node<'a>, of: crate::model::witnesses::WitnessAttachment, slots: crate::cst::SliceSlots<'a>) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::cst::{SliceKey, SliceSlots};
        use crate::model::witnesses::ProjectionStep;
        let step = match slots {
            SliceSlots::Hash(keys) => match keys.into_iter().next()? {
                SliceKey::Named(key, _) => ProjectionStep::HashKey(key),
                SliceKey::Computed(key) => return self.lookup_payload(slice, of, key, LookupBy::Key),
            },
            SliceSlots::Array(at) => match at.into_iter().next()? {
                SliceKey::Named(i, _) => ProjectionStep::ArrayIndex(i),
                SliceKey::Computed(at) => return self.lookup_payload(slice, of, at, LookupBy::Index),
            },
        };
        Some(crate::model::witnesses::WitnessPayload::Projected { base: of, step })
    }

    /// One entry per key of `slots`, each the part of `of` it names.
    fn picked_entries(
        &mut self,
        slice: Node<'a>,
        of: crate::model::witnesses::WitnessAttachment,
        slots: crate::cst::SliceSlots<'a>,
    ) -> Vec<crate::model::witnesses::ListEntry> {
        use crate::cst::{SliceKey, SliceSlots};
        use crate::model::witnesses::{ListEntry, ProjectionStep, WitnessAttachment, WitnessPayload};
        let mut entries = Vec::new();
        let named = |b: &mut Self, step, at| ListEntry::one(b.picked_part(slice, at, WitnessPayload::Projected { base: of.clone(), step }));
        let computed = |b: &mut Self, key: Node<'a>, by: LookupBy| {
            if !b.entry_gives(key).is_one() {
                return ListEntry { value: b.picked_run(slice, &of, key), gives: crate::model::file_analysis::EntryGives::List };
            }
            let at = node_to_span(key);
            ListEntry::one(match b.lookup_payload(slice, of.clone(), key, by) {
                Some(read) => b.picked_part(slice, at, read),
                None => WitnessAttachment::Expr(Span { start: at.start, end: at.start }),
            })
        };
        match slots {
            SliceSlots::Hash(keys) => entries.extend(keys.into_iter().map(|k| match k {
                SliceKey::Named(key, at) => named(self, ProjectionStep::HashKey(key), at),
                SliceKey::Computed(key) => computed(self, key, LookupBy::Key),
            })),
            SliceSlots::Array(at) => entries.extend(at.into_iter().map(|k| match k {
                SliceKey::Named(i, at) => named(self, ProjectionStep::ArrayIndex(i), at),
                SliceKey::Computed(key) => computed(self, key, LookupBy::Index),
            })),
        }
        entries
    }

    /// The part a slice reads by the key written at `key`, laid where the key
    /// starts: the key's own span is the key's value.
    fn picked_part(&mut self, slice: Node<'a>, key: Span, read: crate::model::witnesses::WitnessPayload) -> crate::model::witnesses::WitnessAttachment {
        let at = Span { start: key.start, end: key.start };
        if !self.has_expression_witness(at) {
            self.push_expression(slice, at, read);
        }
        crate::model::witnesses::WitnessAttachment::Expr(at)
    }

    /// What a key of a slice that gives a list picks of `of`: the positions
    /// of a range between two written numbers, else any number of its values.
    fn picked_run(&mut self, slice: Node<'a>, of: &crate::model::witnesses::WitnessAttachment, key: Node<'a>) -> crate::model::witnesses::WitnessAttachment {
        use crate::model::file_analysis::{EntryGives, ListOp, COMPUTED_SLOTS};
        use crate::model::witnesses::{Composite, ListEntry, WitnessPayload};
        let of_hash = slice.field(Field::Hash).or_else(|| slice.field(Field::Hashref)).is_some();
        let op = match crate::cst::constant_range(key, self.source).filter(|_| !of_hash) {
            Some((from, to)) if i64::from(to) - i64::from(from) < COMPUTED_SLOTS as i64 => ListOp::Run { from, to },
            _ => ListOp::Pick,
        };
        let source = self.container_read(slice, of.clone()).unwrap_or_else(|| of.clone());
        let run = Composite::Transform { source: ListEntry { value: source, gives: EntryGives::List }, op, pass: None };
        self.picked_part(slice, node_to_span(key), WitnessPayload::Composite(Box::new(run)))
    }

    /// `splice @a, AT, LEN, …`: the values it takes out, those of the array
    /// as it stood. A position or length no number spells takes any of them.
    #[inline(never)]
    fn taken_run_payload(&mut self, call: Node<'a>) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::file_analysis::ListOp;
        use crate::model::witnesses::{Composite, WitnessPayload};
        let source = self.list_entry(crate::cst::call_arg(call, 0)?);
        let number = |n: usize| crate::cst::call_arg(call, n).map(|a| crate::cst::constant_index(a, self.source));
        let op = match (number(1), number(2)) {
            (None, _) => ListOp::Cut { at: 0, len: None },
            (Some(Some(at)), None) => ListOp::Cut { at, len: None },
            (Some(Some(at)), Some(Some(len))) => ListOp::Cut { at, len: Some(len) },
            _ => ListOp::Grep,
        };
        Some(WitnessPayload::Composite(Box::new(Composite::Transform { source, op, pass: None })))
    }

    /// The element or slice `call` takes out of its container and gives
    /// (`$h{k}` of `delete $h{k}`).
    pub(super) fn taken_element(&self, call: Node<'a>) -> Option<Node<'a>> {
        crate::cst::callee_word(call, self.source)
            .filter(|n| crate::model::builtins::removes_its_element_argument(n))
            .and_then(|_| crate::cst::call_arg(call, 0))
    }

    /// A `shift` / `pop` of a named array and the index of the slot it
    /// takes (`@_`'s are the argument window's, `is_shift_call`).
    fn list_end_take(&self, node: Node<'a>) -> Option<(Node<'a>, i32)> {
        let index = crate::model::builtins::takes_list_end(crate::cst::callee_word(node, self.source)?)?;
        let array = crate::cst::call_arg(node, 0)?;
        matches!(array.kind_of(), Kind::Array | Kind::ArrayDerefExpression).then_some((array, index))
    }

    /// A call to a builtin list operator or view and the one value it is
    /// given (`keys %h`, `reverse(@xs)`). `reverse` over several values
    /// reverses them all, so its operand is the whole argument list.
    pub(super) fn list_op_call(&self, node: Node<'a>) -> Option<(crate::model::file_analysis::ListOp, Node<'a>)> {
        let name = match node.kind_of() {
            Kind::Func1opCallExpression => self.builtin_call_name(node)?,
            _ => self.forward_callee_name(node)?,
        };
        use crate::model::file_analysis::ListOp;
        let op = match crate::model::builtins::builtin_list_op(&name)? {
            ListOp::Each if crate::cst::is_listed_by_a_loop_test(self.syntax, node) => ListOp::EachPair,
            op => op,
        };
        let operand = match node.kind_of() {
            Kind::Func1opCallExpression => node.elements().next()?,
            _ => node.field(Field::Arguments)?,
        };
        Some((op, operand))
    }

    pub(super) fn builtin_call_name(&self, node: Node<'a>) -> Option<String> {
        let token = if node.is(Kind::Function) { Some(node) } else { node.child(0) };
        token.and_then(|n| n.utf8_text(self.source).ok()).map(|t| t.trim().to_string())
    }

    pub(super) fn emit_expr_witness(&mut self, node: Node<'a>) {
        // A written element and the levels on a write's path are the write,
        // not drills: their keys extend the shape
        // (`emit_mutation_extension_witnesses`) instead of being read out of
        // it — unless the write reads the element first (`ElementWrite`), or
        // a `local` saves it, to give it back (`lay_restored_elements`).
        if matches!(node.kind_of(), Kind::HashElementExpression | Kind::ArrayElementExpression)
            && !crate::cst::is_localized(self.syntax, node)
            && !self.read_as_it_is_taken(node)
            && (self.on_write_path(node)
                || self.element_write_kind(node).is_some_and(|w| !w.reads_element()))
        {
            return;
        }
        // A slice assigned to is its keys written, each by its own delta.
        if matches!(node.kind_of(), Kind::SliceExpression | Kind::KeyvalExpression)
            && crate::cst::assignment_targeting(self.syntax, node).is_some()
        {
            return;
        }
        if self.expr_type_depth >= Self::MAX_EXPR_TYPE_DEPTH {
            return;
        }
        self.expr_type_depth += 1;
        // A nested literal re-enters here once per level, and a debug
        // build's `expr_payload` frame is tens of KiB.
        let out = crate::util::stack::with_stack_headroom(|| self.emit_expr_witness_inner(node));
        self.expr_type_depth -= 1;
        out
    }

    /// What a `qw` word is: the string it spells. A backslash may escape the
    /// list's own delimiter, so a word holding one is only some string.
    fn word_type(word: KnownText) -> StatedType {
        match word.contains('\\') {
            true => StatedType::string(),
            false => StatedType::text(word),
        }
    }

    /// The span whose `Expr` witness holds a pair element's value. A node
    /// is witnessed by the walk; a `qw` word, which the walk never visits,
    /// is the string literal it is, witnessed here at the word's own span.
    pub(super) fn element_value_span(&mut self, elem: &crate::cst::Element<'a>) -> Span {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessSource};
        let span = elem.span();
        if let (crate::cst::Element::Word { text, .. }, false) = (elem, self.has_expression_witness(span)) {
            self.push_witness(Witness {
                attachment: WitnessAttachment::Expr(span),
                source: WitnessSource::Builder("expression".into()),
                payload: Self::word_type(text.clone()).into(),
                span,
            });
        }
        span
    }

    /// One "expression"-source witness per `Expr(span)` is the contract:
    /// every emitter of one asks this first.
    pub(super) fn has_expression_witness(&self, span: Span) -> bool {
        use crate::model::witnesses::{WitnessAttachment, WitnessSource};
        self.bag
            .iter_attachment(&WitnessAttachment::Expr(span))
            .any(|w| matches!(&w.source, WitnessSource::Builder(t) if t == "expression"))
    }

    /// The span `node`'s `Expr` witness is filed under. The `\` a prototype
    /// puts before an argument (`prototypes::plan`) is of zero width, so the
    /// reference and what it is taken of are written at one span: the
    /// argument there is the reference, and its operand is filed at the point
    /// it starts at.
    fn witness_span(&self, node: Node<'a>) -> Span {
        let span = node_to_span(node);
        match self.syntax.parent(node) {
            Some(p) if p.is(Kind::RefgenExpression) && node_to_span(p) == span => Span { start: span.start, end: span.start },
            _ => span,
        }
    }

    fn emit_expr_witness_inner(&mut self, node: Node<'a>) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let span = self.witness_span(node);
        if node.is(Kind::ConditionalExpression) {
            let arm_att = WitnessAttachment::BranchArm(span);
            let cond = node.field(Field::Condition);
            let arms = [(node.field(Field::Consequent), true), (node.field(Field::Alternative), false)];
            for (arm, holds) in arms {
                let Some(arm) = arm else { continue };
                for tests in cond.map_or_else(|| vec![Vec::new()], |c| self.value_tests(c, holds)) {
                    self.push_branch_arm(&arm_att, Way::of(arm), arm, tests);
                }
            }
            // The ternary's value IS the agreed arm type: point its
            // Expr(span) at the BranchArm fold.
            self.push_witness(Witness {
                attachment: WitnessAttachment::Expr(span),
                source: WitnessSource::Builder("branch_arm".into()),
                payload: WitnessPayload::Edge(arm_att),
                span,
            });
            return;
        }
        // `LHS || RHS` / `LHS // RHS` — a short-circuit whose value is the
        // LHS when truthy/defined, else the RHS.
        //
        // EXCEPT a `shift`/`$_[N]`-LHS: `my $x = shift // 'd'` is the param-
        // DEFAULT idiom — the value IS the parameter (unknown type); the
        // literal is a definedness fallback, not a type claim. Folding it to
        // the literal poisons downstream narrowed uses (`return $x if
        // $x->isa(...)`). Leave it untyped so the param stays open.
        let fallback_operands = if node.is(Kind::BinaryExpression)
            && matches!(self.get_operator_text(node).as_deref(), Some("||") | Some("//"))
        {
            node.field(Field::Left)
                .filter(|lhs| !self.is_param_pull(*lhs))
                .zip(node.field(Field::Right))
        } else if matches!(crate::cst::assign_op(node), Some(crate::cst::AssignOp::OrElse | crate::cst::AssignOp::DefinedOr)) {
            // `LHS ||= RHS` is `LHS = LHS || RHS`: the same two arms.
            node.field(Field::Left).zip(node.field(Field::Right))
        } else {
            None
        };
        if let Some((lhs, rhs)) = fallback_operands {
            self.emit_expr_witness(lhs);
            let left = self.slot_value(lhs);
            self.push_fallback_arms(span, (left, node_to_span(lhs)), rhs);
            return;
        }
        // Idempotent per span: the walk reaches many expressions twice
        // (child visit first, then the enclosing assignment/invocant
        // emitter). One "expression"-source witness per Expr(span) is
        // the contract; identical duplicates only bloat the bag.
        if self.has_expression_witness(span) {
            return;
        }
        if let Some(payload) = self.expr_payload(node) {
            self.push_expression(node, span, payload);
        } else {
            // `expr_payload` returned None — either the callee
            // sym isn't in the table yet (forward-defined sub),
            // or our parent visitor fired before this node's own
            // walker emitted its Ref (push-before-children
            // ordering). Both cases share one recovery: queue the
            // node and re-call `expr_payload` post-walk against
            // the now-final symbol table + refs.
            //
            // Don't queue node kinds `expr_payload` doesn't claim
            // — `expr_payload`'s match is the single source of
            // truth for "can this resolve later." Anything that
            // returns None for a structural reason (unsupported
            // syntax) will return None again post-walk, and the
            // retry is a no-op.
            self.unresolved_expr_nodes.push(node);
        }
    }

    /// The value read at `span`, `node`'s own or a part of what `node` reads,
    /// and where in the order of evaluation `node` stands.
    fn push_expression(&mut self, node: Node<'a>, span: Span, payload: crate::model::witnesses::WitnessPayload) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let reads_binding = match &payload {
            WitnessPayload::Edge(t) | WitnessPayload::Projected { base: t, .. } => t.is_temporal(),
            _ => false,
        };
        self.push_witness(Witness {
            attachment: WitnessAttachment::Expr(span),
            source: WitnessSource::Builder("expression".into()),
            payload,
            span,
        });
        // A read the source places after a statement it runs before
        // must not see that statement's writes (`$x = f($x) if defined $x`).
        if let Some(stmt) = reads_binding
            .then(|| self.runs_before(node))
            .flatten()
        {
            self.push_witness(Witness {
                attachment: WitnessAttachment::Expr(span),
                source: WitnessSource::Builder("evaluation_order".into()),
                payload: WitnessPayload::EvaluatedBefore(stmt),
                span,
            });
        }
        if let Some(store) = reads_binding.then(|| self.handed_on_past(node)).flatten() {
            self.push_witness(Witness {
                attachment: WitnessAttachment::Expr(span),
                source: WitnessSource::Builder("evaluation_order".into()),
                payload: WitnessPayload::EvaluatedAfter(store),
                span,
            });
        }
    }

    /// `way` as one of the arms on `of`, a [`WitnessAttachment::BranchArm`].
    /// One with no value of its own (`undef`, `()`, the die path of `eval`)
    /// is marked like a `return undef` arm, so `BranchArmFold` lifts
    /// `{T, undef}` to `Optional<T>`, except that `()` where a list is asked
    /// of the choice, as `asked` stands, gives no values (`tags::UndefArm`).
    /// It runs only where `tests` hold.
    fn push_branch_arm(&mut self, of: &crate::model::witnesses::WitnessAttachment, way: Way<'a>, asked: Node<'a>, tests: Vec<crate::model::witnesses::ValueTest>) {
        use crate::model::file_analysis::ListForm;
        use crate::model::witnesses::{tags, CallDemand, SiteDemand, Witness, WitnessPayload, WitnessSource};
        let (source, payload, at) = match way {
            Way::Undef(at, tags::UndefArm::EmptyList) if self.call_demand(asked) == Some(SiteDemand::Is(CallDemand::List)) => {
                ("branch_arm", StatedType::tuple_of(Vec::new(), ListForm::Values).into(), at)
            }
            Way::Undef(at, spelling) => (
                tags::FACT_UNDEF_ARM,
                WitnessPayload::Fact { family: tags::FACT_UNDEF_ARM.into(), key: String::new(), value: spelling.as_fact_value() },
                at,
            ),
            Way::Value(arm) => {
                // The arm's own Expr(span) carries its payload first.
                self.emit_expr_witness(arm);
                ("branch_arm", self.slot_value(arm), arm)
            }
        };
        let payload = payload.under(tests);
        self.push_witness(Witness {
            attachment: of.clone(),
            source: WitnessSource::Builder(source.into()),
            payload,
            span: node_to_span(at),
        });
    }

    /// `eval`'s value, its [`Self::eval_ways`] folded as a ternary's arms
    /// are. Once per span, like every expression witness. `None` for a block
    /// that states no value.
    fn eval_payload(&mut self, eval: Node<'a>) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let ways = self.eval_ways(eval);
        if ways.is_empty() {
            return None;
        }
        let arm_att = WitnessAttachment::BranchArm(node_to_span(eval));
        if self.bag.for_attachment(&arm_att).is_empty() {
            for way in ways {
                self.push_branch_arm(&arm_att, way, eval, Vec::new());
            }
        }
        Some(WitnessPayload::Edge(arm_att))
    }

    /// Type `Expr(span)` as a short-circuit of the value `left` and `rhs`. The RHS is
    /// the guaranteed FLOOR (`$ENV{X} || 10` returns the literal default
    /// whenever the env var is unset), so it rides a distinct `fallback_arm`
    /// source; `BranchArmFold` prefers it when the arms disagree or the LHS
    /// can't be typed. Reuses the ternary's BranchArm machinery — one speller
    /// for "this expression's value is one of these arms"; `BranchArmFold`
    /// joins them.
    pub(super) fn push_fallback_arms(&mut self, span: Span, (left, left_at): (crate::model::witnesses::WitnessPayload, Span), rhs: Node<'a>) {
        use crate::model::witnesses::{tags, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let arm_att = WitnessAttachment::BranchArm(span);
        // Once per span, like every expression witness: a second copy of the
        // LHS arm would read to `BranchArmFold` as two agreeing arms.
        if !self.bag.for_attachment(&arm_att).is_empty() {
            return;
        }
        // The left arm's value is the left once it passed the test: the
        // `Defined` projection every guard reads, so a left still being
        // solved is stripped by the solver's term, not kept whole.
        let payload = match left {
            WitnessPayload::Edge(base) => WitnessPayload::Projected {
                base,
                step: crate::model::witnesses::ProjectionStep::Defined(crate::model::witnesses::Unstripped::Itself),
            },
            scalar => scalar,
        };
        self.push_witness(Witness {
            attachment: arm_att.clone(),
            source: WitnessSource::Builder("branch_arm".into()),
            payload,
            span: left_at,
        });
        // Whether the fallback leaves is its own answer (`Never`), read at
        // query time; the fact only says this is a short-circuit.
        self.push_witness(Witness {
            attachment: arm_att.clone(),
            source: WitnessSource::Builder(tags::FACT_SHORT_CIRCUIT.into()),
            payload: WitnessPayload::Fact {
                family: tags::FACT_SHORT_CIRCUIT.into(),
                key: String::new(),
                value: crate::model::witnesses::FactValue::Bool(true),
            },
            span: node_to_span(rhs),
        });
        self.emit_expr_witness(rhs);
        let payload = self.slot_value(rhs);
        self.push_witness(Witness {
            attachment: arm_att.clone(),
            source: WitnessSource::Builder("fallback_arm".into()),
            payload,
            span: node_to_span(rhs),
        });
        self.push_witness(Witness {
            attachment: WitnessAttachment::Expr(span),
            source: WitnessSource::Builder("branch_arm".into()),
            payload: WitnessPayload::Edge(arm_att),
            span,
        });
    }

    /// A free call's `Invoke`: the callee as written, the local sub it
    /// resolved to (`None` = look it up across files), and its arguments.
    /// A free call's value where the callee is a sub of this file: its
    /// `Invoke`. During the walk it answers None, so the node queues for
    /// `resolve_forward_expr_witnesses`: a sub of the file resolves locally
    /// there, and only what is still unresolved is looked up across files.
    fn local_function_payload(&mut self, node: Node<'a>) -> Option<crate::model::witnesses::WitnessPayload> {
        let called = self.called_sub_name(node)?;
        // Type::Tiny constraint constructor (`InstanceOf['Foo']`): the
        // call is a *value* of type `TypeConstraintOf(inner)` — you
        // call `->check` on it, not Foo's methods. Its spelling is
        // folded through the plugin's vocabulary (`fold_constraint`),
        // which returns the whole constraint value: it is the half
        // that knows whether a name it owns has an expressible inner.
        if let Some(c) = self.fold_constraint(node, self.source, super::frameworks::Spelled::Written) {
            return Some(c.into());
        }
        // Which declaration a name runs is known once the file is read: a
        // later one may replace what is declared so far.
        if !self.declarations_settled {
            return None;
        }
        if self.forward_callee_name(node).is_some_and(|written| self.runs_over_own_sub(&written, node)) {
            return None;
        }
        match self.called_sub_at(&called, node) {
            super::HeldBy::Sub(sid) => Some(self.call_invoke(node, called, Some(sid))),
            super::HeldBy::Unknown => Some(StatedType::unknown().into()),
            // What another file gave the name: its import says, where one
            // does. A qualified name says nothing but whose it is left as.
            super::HeldBy::Elsewhere => match self.find_callee_symbol(&called, node.start_position()) {
                Some(_) if self.import_bound_callee(node, &called).is_none() => Some(StatedType::unknown().into()),
                _ => None,
            },
        }
    }

    /// `meth Class(ARGS)` read as `Class->meth(ARGS)`: a constructor bakes
    /// like `Class->new`; any other method is the `Invoke` of `meth` on
    /// `Class`, the call's own `MethodCall` ref's where the refs took the
    /// method reading.
    fn indirect_method_payload(
        &mut self,
        node: Node<'a>,
        io: crate::cst::IndirectObjectCall<'a>,
    ) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::witnesses::{Callee, Lookup, WitnessAttachment, WitnessPayload};
        let method = io.method.utf8_text(self.source).ok()?.to_string();
        let class = io.class.utf8_text(self.source).ok()?.to_string();
        if crate::model::conventions::is_constructor_name(&method) {
            return Some(self.class_named(class).into());
        }
        let method_ref = self.call_refs.get(&node.id()).and_then(|refs| {
            refs.iter().copied().find(|&i| matches!(self.refs[i].kind, RefKind::MethodCall { .. }))
        });
        if let Some(idx) = method_ref {
            return Some(WitnessPayload::Edge(WitnessAttachment::Expression(RefIdx(idx as u32))));
        }
        let args: Vec<Node<'a>> = match io.arguments {
            Some(a) if crate::cst::is_list_literal(a) => crate::cst::NodeExt::elements(&a).collect(),
            Some(a) => vec![a],
            None => Vec::new(),
        };
        Some(WitnessPayload::Invoke {
            callee: Callee::Method { name: method, lookup: Lookup::Named(class), constructs: false, beside: false },
            receiver: None,
            args: Some(self.call_operands(&args)),
            demand: self.call_demand(node),
        })
    }

    /// A site only the index reads (`Question::IndirectCall`): the method
    /// reading where the question holds, else `function`.
    fn held_indirect_payload(
        &mut self,
        node: Node<'a>,
        io: crate::cst::IndirectObjectCall<'a>,
        site: crate::model::file_analysis::IndirectSite,
        function: crate::model::witnesses::WitnessPayload,
    ) -> Option<crate::model::witnesses::WitnessPayload> {
        let method = self.indirect_method_payload(node, io)?;
        Some(crate::model::witnesses::WitnessPayload::Where {
            question: Box::new(crate::model::file_analysis::Question::IndirectCall(Box::new(site))),
            then: Box::new(method),
            otherwise: Some(Box::new(function)),
        })
    }

    fn call_invoke(
        &mut self,
        node: Node<'a>,
        name: String,
        local: Option<SymbolId>,
    ) -> crate::model::witnesses::WitnessPayload {
        use crate::model::witnesses::Callee;
        let callee = match local {
            Some(_) => Callee::Function { name, local, member_of: None, constructs: None, fallback: None, beside: false },
            None => Callee::Bare { package: self.import_scope_at(node.start_position()).package().to_string(), name },
        };
        crate::model::witnesses::WitnessPayload::Invoke {
            callee,
            receiver: None,
            args: Some(self.passed_to_sub(node)),
            demand: self.call_demand(node),
        }
    }

    /// A call this file never defines the callee of, once the symbol table is
    /// final: an `Invoke` the registry resolves at query time, through the
    /// callee's exporters, or for a qualified call (`Foo::bar()`) as the
    /// package's member it names. A builtin is not a sub: it answers its
    /// return slot from `model::builtins`.
    fn imported_call_payload(&mut self, node: Node<'a>, classes: &std::collections::HashSet<String>) -> Option<crate::model::witnesses::WitnessPayload> {
        let calls = match node.kind_of() {
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression | Kind::Func1opCallExpression => true,
            // A bare word may call another file's sub (`my $v = mk;`): the
            // `Invoke` answers when one is found. Before an arrow it is the
            // class it spells unless its package has a sub of the name,
            // which `imported_function_payload` asks. A word this file says
            // is a class is not asked about: a question only another file
            // can close stays open in every stored answer that reads it.
            Kind::Bareword => {
                !self.receiver_words.contains(&node.id())
                    || node.text(self.source).is_some_and(|w| !classes.contains(w) || self.import_bound_callee(node, w).is_some())
            }
            _ => false,
        };
        if !calls || self.is_bless_call(node)
        {
            return None;
        }
        match self.indirect_reading(node) {
            Some(super::visit_method::IndirectReading::Method(_)) => None,
            Some(super::visit_method::IndirectReading::Held(io, site)) => {
                let function = self.imported_function_payload(node)?;
                self.held_indirect_payload(node, io, site, function)
            }
            None => self.imported_function_payload(node),
        }
    }

    /// The words this file itself says are classes: a package it declares, a
    /// qualified module it loads, a parent it names. A module of one word may
    /// export a sub of its own name (`use boolean; boolean->isTrue`).
    fn classes_spelled(&self) -> std::collections::HashSet<String> {
        let declared = self.namespace_ranges.iter().map(|r| r.namespace.clone());
        let loaded = self.imports.iter().map(|i| i.module_name.clone()).filter(|m| m.contains(crate::model::conventions::PERL_SEP));
        let parents = self.package_parents.to_map().into_values().flatten();
        declared.chain(loaded).chain(parents).collect()
    }

    /// A free call's value where the callee is no sub of this file.
    fn imported_function_payload(&mut self, node: Node<'a>) -> Option<crate::model::witnesses::WitnessPayload> {
        let written = self.forward_callee_name(node)?;
        let called = self.called_sub_name(node)?;
        let (qualifier, leaf) =
            crate::model::file_analysis::split_qualified(&called, &crate::model::conventions::PERL_SPELLINGS);
        // A `use` that names the callee binds it to its module's sub, under
        // the name the module declares (`-as` / a plugin's rename); a bare
        // `use` binds what the module exports, which only the index knows.
        let package = match qualifier {
            // A builtin's value is its own return slot, the same one the
            // named-unary arm reads; a builtin with none says nothing.
            _ if self.runs_builtin(&written, node) => {
                let plain = self.builtin_value(&written, node)?;
                return Some(self.operator_payload(node, plain));
            }
            Some(package) => Some((super::visit_use::qualifier_package(package).to_string(), leaf.to_string())),
            // A word before an arrow is a sub its package has or a class,
            // never any module's sub of the name, so it asks its package.
            None => self.import_bound_callee(node, &called).or_else(|| {
                let package = || self.import_scope_at(node.start_position()).package().to_string();
                self.receiver_words.contains(&node.id()).then(|| (package(), called.clone()))
            }),
        };
        match package {
            Some((package, name)) => {
                // A keyword a `use` installs has no sub for a reader to miss.
                let imported = self.imports.binding(self.import_scope_at(node.start_position()), &written);
                let listed = imported.is_some_and(|(_, sym)| !sym.keyword) && crate::model::builtins::is_builtin(&written);
                let over = listed.then(|| written.as_str().into());
                Some(crate::model::witnesses::WitnessPayload::Invoke {
                    callee: crate::model::witnesses::Callee::Package { package, name, over },
                    receiver: None,
                    args: Some(self.passed_to_sub(node)),
                    demand: self.call_demand(node),
                })
            }
            None => Some(self.call_invoke(node, called, None)),
        }
    }

    /// The module a `use` in scope at `call` binds `called` to, and the
    /// name the module declares it under.
    pub(super) fn import_bound_callee(&self, call: Node<'a>, called: &str) -> Option<(String, String)> {
        self.imports
            .binding(self.import_scope_at(call.start_position()), called)
            .map(|(import, sym)| (import.module_name.clone(), sym.remote().to_string()))
    }

    /// Callee name for an expression node whose `expr_payload` arm mints a
    /// free call's `Invoke`, **as written** — a qualifier is kept, because
    /// `Foo::bar()` and `bar()` do not name the same sub and only the
    /// qualifier says which. `None` for any other kind. Sole source of truth
    /// for "what sub does this node reference" — `expr_payload`'s call arm
    /// calls this for the live lookup, and `find_callee_symbol` is what
    /// decides whether the qualifier admits a local sub.
    pub(super) fn forward_callee_name(&self, node: Node<'a>) -> Option<String> {
        let raw = match node.kind_of() {
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
                node.field(Field::Function)?.utf8_text(self.source).ok()?
            }
            Kind::Bareword => node.utf8_text(self.source).ok()?,
            _ => self.sub_in_place_of_unary(node)?,
        };
        Some(raw.to_string())
    }

    /// The sub `node` calls: its name as written, a sigil aside (`&f` runs
    /// the sub `f`). Whether the name may be a builtin's is asked of
    /// `forward_callee_name`, which keeps the sigil.
    pub(super) fn called_sub_name(&self, node: Node<'a>) -> Option<String> {
        crate::cst::sub_by_sigil(node, self.source).map(str::to_string).or_else(|| self.forward_callee_name(node))
    }

    /// Every call that runs a sub is stated as its `Invoke`, a statement of
    /// its own included, so what it passes is there to be asked about whether
    /// or not anything reads what it answers
    /// (`docs/adr/calls-are-invokes.md`). A builtin's call has no callee to
    /// ask.
    fn state_every_call(&mut self) {
        const CALLS: [Kind; 4] =
            [Kind::FunctionCallExpression, Kind::AmbiguousFunctionCallExpression, Kind::CoderefCallExpression, Kind::MethodCallExpression];
        for call in self.syntax.file_nodes_of_kind(&CALLS) {
            let call = call.ts();
            let runs_builtin = crate::cst::called_value(call).is_none()
                && self.forward_callee_name(call).is_some_and(|name| self.runs_builtin(&name, call));
            if !runs_builtin {
                self.emit_expr_witness(call);
            }
        }
    }

    /// Post-walk: re-call `expr_payload` on every queued node. By
    /// this point the symbol table is final (forward sub refs
    /// resolve) and every node's Ref has been emitted (parent
    /// visitors that fired before child walks now have refs to
    /// chase). Same `expression` source tag and span as the
    /// walk-time path, so reducers can't tell the two emission
    /// sites apart. Nodes that still return None (cross-file
    /// imports without a local sym, syntax `expr_payload` doesn't
    /// claim) are silently dropped — the bag is monotone, no
    /// negative witnesses.
    pub(super) fn resolve_forward_expr_witnesses(&mut self) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessSource};
        for call in std::mem::take(&mut self.gate_calls) {
            self.emit_expr_witness(call);
        }
        self.state_every_call();
        let classes = self.classes_spelled();
        // A call's payload emits its arguments, which may queue in their turn.
        let mut tried = std::collections::HashSet::new();
        while !self.unresolved_expr_nodes.is_empty() {
            for node in std::mem::take(&mut self.unresolved_expr_nodes) {
                // A later pass may have emitted the node since it queued (a gate
                // names its call once every sub is declared).
                let span = node_to_span(node);
                if !tried.insert(node.id()) || self.has_expression_witness(span) {
                    continue;
                }
                let Some(payload) = self.expr_payload(node).or_else(|| self.imported_call_payload(node, &classes))
                else {
                    continue;
                };
                self.push_witness(Witness {
                    attachment: WitnessAttachment::Expr(span),
                    source: WitnessSource::Builder("expression".into()),
                    payload,
                    span,
                });
            }
        }
    }

    /// Publish witnesses for one explicit `return EXPR`:
    /// - `Expr(body_span)` is populated by `emit_expr_witness` —
    ///   directly with the body's payload for non-ternary, or
    ///   recursively with per-arm `branch_arm` Edges for ternary.
    /// - `SymbolReturnArm(sub_id)` gets one `Edge(Expr(body_span))`
    ///   witness per arm. `SymbolReturnArmFold` claims this
    ///   attachment and joins the arms (`join_return_arms`).
    /// - `Symbol(sub_id)` carries one `Edge(SymbolReturnArm(sub_id))`
    ///   per sub (`link_return_arms`) so consumers querying the
    ///   symbol's return walk through to the arm-fold.
    pub(super) fn publish_return_arm_witnesses(&mut self, return_node: Node<'a>, scope: ScopeId) {
        use crate::model::witnesses::tags;
        let Some(back) = crate::cst::handed_back(return_node) else { return };
        let arm_span = match back {
            crate::cst::HandedBack::Value(Some(body)) => node_to_span(body),
            crate::cst::HandedBack::Value(None) | crate::cst::HandedBack::Unseen => node_to_span(return_node),
        };

        let Some(sub_name) = self.enclosing_sub_name() else { return };
        let Some(sym_id) = self.find_sub_symbol_for(&sub_name, scope) else { return };

        // A bare `return;`, `return undef`, and `return ()` are undef arms —
        // the sub's value is optional. `()` is a `stub_expression` and
        // coerces to undef in scalar context, which is the ternary side's
        // rule too (`emit_expr_witness`); the two spellings of "this arm is
        // undef" must not disagree about which syntax counts.
        //
        // None of the three has an rvalue type to ride an `Expr` edge, so
        // mark the arm with a Fact the fold counts; the join lifts
        // `{T, undef}` to `Optional<T>`, and all-undef to `Undef`.
        // Which undef spelling — see `tags::UndefArm`. A bare `return;` is
        // the EMPTY list in list context, so it groups with `()`, not with
        // `return undef`.
        let runs = self.arm_runs(return_node);
        let body = match back {
            crate::cst::HandedBack::Value(Some(body)) => body,
            crate::cst::HandedBack::Value(None) => {
                self.push_return_undef_arm(sym_id, arm_span, tags::UndefArm::EmptyList, runs);
                return;
            }
            crate::cst::HandedBack::Unseen => {
                self.push_return_arm(sym_id, arm_span, StatedType::unknown().into(), runs);
                return;
            }
        };
        self.emit_expr_witness(body);
        for (way, demand) in self.ways_out(body, runs.runs) {
            match way {
                Way::Undef(at, spelling) => self.push_return_undef_arm(sym_id, node_to_span(at), spelling, demand),
                Way::Value(value) => {
                    self.emit_expr_witness(value);
                    self.push_return_value_arm(sym_id, node_to_span(value), demand)
                }
            }
        }
    }

    /// The class a compile-time token operand names (`__PACKAGE__`), read
    /// off the token's own type so no consumer spells it.
    pub(super) fn token_class(&self, node: Node<'a>) -> Option<String> {
        if !node.is(Kind::Func0opCallExpression) {
            return None;
        }
        self.infer_expression_result_type(node)?.bare_class().map(str::to_string)
    }

    /// Whether a class operand names the package the walk is in: a token
    /// naming it, or its name spelled as a bareword class.
    pub(super) fn names_current_package(&self, node: Node<'a>) -> bool {
        let Some(cur) = self.current_package.as_deref() else { return false };
        match self.token_class(node) {
            Some(c) => c == cur,
            None => node.is(Kind::Package) && node.utf8_text(self.source).ok() == Some(cur),
        }
    }

    /// What the builtin `name` gives, called at `node`.
    fn builtin_value(&self, name: &str, node: Node<'a>) -> Option<StatedType> {
        use crate::cst::Groups;
        let held = crate::model::builtins::builtin_returns(name)?;
        if crate::model::builtins::READS_RECORDS.contains(&name) && self.reads_whole(node) {
            // Nothing left to read gives no value.
            return Some(StatedType::tuple_of(vec![StatedType::string().maybe_absent()], crate::model::file_analysis::ListForm::Values));
        }
        let undef_among_parts = crate::model::builtins::cuts_by_a_pattern(name)
            && crate::cst::call_arg(node, 0).is_some_and(|by| match by.kind_of() {
                Kind::MatchRegexp => crate::cst::groups_of(by, self.source) != Groups::None,
                Kind::StringLiteral => by.text(self.source).is_some_and(crate::model::conventions::pattern_captures),
                _ => true,
            });
        Some(match undef_among_parts {
            true => StatedType::list_of(StatedType::string().maybe_undef(), crate::model::file_analysis::ListForm::Values),
            false => held.into(),
        })
    }

    /// Infer the result type of an expression (not its operands — those are handled elsewhere).
    /// e.g. `$a + $b` produces Numeric, `$a . $b` produces String.
    pub(super) fn infer_expression_result_type(&self, node: Node<'a>) -> Option<StatedType> {
        match node.kind_of() {
            Kind::BinaryExpression => {
                let op = self.get_operator_text(node);
                match op.as_deref() {
                    Some("+" | "-" | "*" | "/" | "%" | "**" | "<<" | ">>") => Some(StatedType::number()),
                    Some("." | "x" | "&." | "|." | "^.") => Some(StatedType::string()),
                    _ => crate::cst::pattern_op(node, self.source).map(pattern_value),
                }
            }
            // A comparison yields a boolean, EXCEPT the ordering operators
            // `<=>` / `cmp` (which the grammar files under equality) — those
            // return -1/0/1, a number. `eq`/`ne` sort under equality too;
            // `lt`/`gt`/… under relational.
            Kind::EqualityExpression | Kind::RelationalExpression => {
                match self.get_operator_text(node).as_deref() {
                    Some("<=>" | "cmp") => Some(StatedType::number()),
                    Some(_) => Some(StatedType::boolean()),
                    None => None,
                }
            }
            // `!$x` / `!!$x` is the boolify idiom; `not $x` its low-prec
            // spelling. `-$x` / `+$x` / `\$x` are also `unary_expression`,
            // so gate on the operator.
            Kind::LogicalNotExpression => Some(StatedType::boolean()),
            Kind::UnaryExpression => match self.get_operator_text(node).as_deref() {
                Some("!") => Some(StatedType::boolean()),
                // A number or a string by its operand (`-'foo'` is `'-foo'`).
                Some("-" | "~") => Some(StatedType::unknown()),
                Some("~.") => Some(StatedType::string()),
                _ => None,
            },
            Kind::PostincExpression | Kind::PreincExpression => Some(StatedType::number()),
            Kind::ReadlineExpression | Kind::CommandString | Kind::CommandHeredocToken | Kind::FileglobExpression => {
                self.builtin_value(crate::cst::builtin_written_as_operator(node)?, node)
            }
            Kind::MatchRegexp | Kind::SubstitutionRegexp | Kind::TransliterationExpression => {
                Some(pattern_value(crate::cst::pattern_op(node, self.source)?))
            }
            Kind::Func1opCallExpression | Kind::Func0opCallExpression => {
                let name = node.child(0)?.utf8_text(self.source).ok()?;
                use crate::model::conventions::CompileTimeToken;
                match CompileTimeToken::parse(name) {
                    // `package_at_pos`, not the scope walk: top-level code
                    // under `package Foo;` sits in the file scope, whose
                    // package is `main`.
                    Some(CompileTimeToken::Package) => {
                        return self.package_at_pos(node.start_position()).map(|c| self.class_named(c));
                    }
                    Some(CompileTimeToken::Sub) => {
                        return Some(self.holding(Some(self.coderef_return_edge_for(node)?)));
                    }
                    Some(CompileTimeToken::File) => return Some(StatedType::string()),
                    Some(CompileTimeToken::Line) => return Some(StatedType::number()),
                    None => {}
                }
                self.builtin_value(name, node)
            }
            _ => None,
        }
    }

    /// Record a `$x->[i]` / `$x->()` deref whose receiver is a plain
    /// variable, for the deref diagnostics (the array/code analog of the
    /// method-call / hash-deref refs). A receiver that is a part of a
    /// variable is recorded by the place survey (`place_disturbances`),
    /// only when a narrowing names its root; a value (`f()->[0]`) is never
    /// narrowed, so it is skipped.
    pub(super) fn record_arrow_deref(
        &mut self,
        node: Node<'a>,
        receiver: Node<'a>,
        form: crate::model::file_analysis::DerefForm,
    ) {
        if !crate::cst::is_plain_scalar(receiver) {
            return;
        }
        let Some(name) = crate::cst::canonical_var_name(receiver, self.source) else { return };
        let dies_on_undef = self.deref_dies_on_undef(node, &form);
        let place = crate::model::file_analysis::Place::variable(self.binding_key_here(&name, receiver.start_position()));
        let span = node_to_span(node);
        self.arrow_deref_sites.push(crate::model::file_analysis::ArrowDerefSite {
            receiver: name,
            place: Box::new(place),
            span,
            form,
            dies_on_undef,
            evaluated_before: self.evaluated_before(node),
        });
    }

    /// Whether the deref at `node` dies on an undef receiver: a call
    /// always does; an element access does where the `autovivification`
    /// hints in force forbid vivifying its receiver, and vivifies it
    /// otherwise.
    pub(super) fn deref_dies_on_undef(&self, node: Node<'a>, form: &crate::model::file_analysis::DerefForm) -> bool {
        use crate::model::file_analysis::{hint_in, vivify_dies_in, LexicalHint, VivifyAccess};
        if form.dies_on_undef() {
            return true;
        }
        let at = node.start_position();
        let scope = self.scope_of(node);
        // Most files never say `no autovivification`; asking the scopes
        // first spares every element access its climb to its context.
        let any_off = [VivifyAccess::Fetch, VivifyAccess::Store, VivifyAccess::Exists, VivifyAccess::Delete]
            .into_iter()
            .any(|a| hint_in(&self.scopes, scope, at, LexicalHint::NoVivify(a)));
        any_off && vivify_dies_in(&self.scopes, scope, at, crate::cst::vivify_context(self.syntax, node, self.source))
    }

    /// Infer types from binary operator expressions.
    pub(super) fn infer_binary_op_type(&mut self, node: Node<'a>) {
        let op = self.get_operator_text(node);
        match op.as_deref() {
            // Numeric operators: both operands are Numeric
            Some("+" | "-" | "*" | "/" | "%" | "**") => {
                for i in 0..node.named_child_count() {
                    if let Some(child) = node.named_child(i) {
                        self.observe(child, node, ScalarUse::Numeric);
                    }
                }
            }
            // String operators: both operands are String
            Some("." | "x") => {
                for i in 0..node.named_child_count() {
                    if let Some(child) = node.named_child(i) {
                        self.observe(child, node, ScalarUse::String);
                    }
                }
            }
            // Regex match: LHS is String, RHS is Regexp
            Some("=~" | "!~") => {
                if let Some(lhs) = crate::cst::nth_element(node, 0) {
                    self.observe(lhs, node, ScalarUse::String);
                }
                if let Some(rhs) = crate::cst::nth_element(node, 1) {
                    self.observe(rhs, node, ScalarUse::Regexp);
                }
            }
            _ => {}
        }
    }

    /// Infer types from comparison operators (equality_expression, relational_expression).
    pub(super) fn infer_comparison_type(&mut self, node: Node<'a>) {
        let op = self.get_operator_text(node);
        let observed = match op.as_deref() {
            Some("==" | "!=" | "<=>" | "<" | ">" | "<=" | ">=") => Some(ScalarUse::Numeric),
            Some("eq" | "ne" | "lt" | "gt" | "le" | "ge" | "cmp") => Some(ScalarUse::String),
            _ => None,
        };
        if let Some(obs) = observed {
            for i in 0..node.named_child_count() {
                if let Some(child) = node.named_child(i) {
                    self.observe(child, node, obs.clone());
                }
            }
        }
    }

    /// Get the operator text from a binary/comparison/equality expression.
    /// The operator is the first unnamed child between the two named children.
    pub(super) fn get_operator_text(&self, node: Node<'a>) -> Option<String> {
        for i in 0..node.child_count() {
            if let Some(child) = node.child(i) {
                if !child.is_named() {
                    let text = child.utf8_text(self.source).ok()?;
                    // Skip parens, brackets, etc.
                    if !matches!(text, "(" | ")" | "[" | "]" | "{" | "}" | "," | ";") {
                        return Some(text.to_string());
                    }
                }
            }
        }
        None
    }
}

/// What a pattern operator gives: in a list, for a match.
fn pattern_value(op: crate::cst::PatternOp) -> StatedType {
    use crate::cst::{Groups, PatternOp};
    let list = |of| StatedType::list_of(of, crate::model::file_analysis::ListForm::Values);
    match op {
        PatternOp::Refuses => StatedType::boolean(),
        PatternOp::Counts => StatedType::number(),
        PatternOp::Copies => StatedType::string(),
        // The text of each match.
        PatternOp::Match { every: true, groups: Groups::None } => list(StatedType::string()),
        // A single `1`.
        PatternOp::Match { every: false, groups: Groups::None } => list(StatedType::number()),
        // A group that took no part is undef.
        PatternOp::Match { every: _, groups: Groups::Some } | PatternOp::Match { every: true, groups: Groups::Unsure } => {
            list(StatedType::string().maybe_undef())
        }
        PatternOp::Match { every: false, groups: Groups::Unsure } => {
            let either = [Some(StatedType::string()), Some(StatedType::number())];
            let either = StatedType::any_of(either, &crate::model::file_analysis::Unordered).unwrap_or_else(StatedType::unknown);
            list(either.maybe_undef())
        }
    }
}
