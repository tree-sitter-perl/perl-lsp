//! Method-call visitor and friends: func1op/refgen, group accessors,
//! hash-element and anonymous-hash visitors.

use super::*;
use crate::cst::LiteralShape;

impl<'a> Builder<'a> {
    /// Handle func1op_call_expression: abs($x), length($s), int($n), etc.
    /// The function name is the first child (keyword), the arg is a named child.
    pub(super) fn visit_func1op(&mut self, node: Node<'a>) {
        let name = node.child(0)
            .and_then(|c| c.utf8_text(self.source).ok())
            .unwrap_or("");
        // `__PACKAGE__` names the package it sits in: a reference to it,
        // so goto-def lands on the `package` statement and references of
        // the package see it. It does not spell the name, so rename leaves
        // it (`RefBinding::CurrentPackage`).
        if crate::model::conventions::is_current_package_token(name) {
            if let (Some(pkg), Some(kw)) = (self.current_package.clone(), node.child(0)) {
                self.add_bound_ref(
                    RefKind::PackageRef,
                    node_to_span(kw),
                    pkg,
                    AccessKind::Read,
                    Some(RefBinding::CurrentPackage),
                );
            }
        }
        // Rule 7: the keyword is a meaningful token and gets its own ref.
        // Without one, `ref_at` at an invocant-position builtin
        // (`shift->SUPER::new`) fell through to the ENCLOSING MethodCall —
        // goto-def answered the method from a token nobody minted while
        // references answered nothing (the consistency net's KNOWN pair).
        // Bound to CORE — the namespace Perl itself gives builtins — so the
        // identity can never cross-link to a user sub of the same name;
        // `rename_kind_at` declines CORE (a builtin is not renameable) and
        // the in-file occurrence union serves highlights/references.
        if !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase()) {
            if let Some(kw) = node.child(0) {
                self.add_bound_ref(
                    RefKind::FunctionCall,
                    node_to_span(kw),
                    name.to_string(),
                    AccessKind::Read,
                    Some(RefBinding::Function { package: "CORE".to_string() }),
                );
            }
        }
        // Push type constraint on the argument
        if let Some(obs) = crate::model::builtins::builtin_first_arg_use(name) {
            if let Some(arg) = node.named_child(0) {
                self.observe(arg, node, obs);
            }
        }
        self.queue_children(node);
    }

    /// Handle `\&name` and `\&Pkg::name` refgen expressions.
    /// Emits a FunctionCall ref at the sub-name span so goto-def and references
    /// resolve to the sub definition. The `expr_payload` / `coderef_return_edge_for`
    /// paths own the CodeRef type witness; this visitor owns the navigation ref.
    pub(super) fn visit_refgen(&mut self, node: Node<'a>) {
        // Extract name(s) — `extract_names_from_refgen` handles plain names,
        // qualified names, and const-foldable `\&$var` cases.
        let names = self.extract_names_from_refgen(node);
        if !names.is_empty() {
            // The `function` child wraps the `&name` form; use the varname
            // node's span so the ref lands on the identifier, not the `&`.
            let varname = node.named_child(0).and_then(|func_node| {
                // func_node is aliased as "function"; its named child is "varname".
                func_node.named_child(0)
            });
            let name_span = varname.map(node_to_span).unwrap_or_else(|| node_to_span(node));

            if let Some(varname) = varname {
                if let Ok(raw) = varname.utf8_text(self.source) {
                    self.add_qualifier_ref(varname, raw);
                }
            }
            for name in names {
                let pkg = self.resolve_call_package(&name, name_span.start);
                self.add_bound_ref(
                    RefKind::FunctionCall,
                    name_span,
                    name,
                    AccessKind::Read,
                    pkg.map(|package| crate::model::file_analysis::RefBinding::Function { package }),
                );
            }
        }
        self.references.push(node);
        // Still descend: `\@array`, `\%hash`, `\$scalar` children may carry
        // variable refs that the walk needs to see.
        self.queue_children(node);
    }

    /// Extract the first argument node from a function call.
    pub(super) fn first_call_arg(&self, call_node: Node<'a>) -> Option<Node<'a>> {
        let args = call_node.field(Field::Arguments)?;
        match crate::cst::literal_shape(args) {
            Some(LiteralShape::List) => crate::cst::nth_element(args, 0),
            _ => Some(args), // single arg (ambiguous_function_call_expression)
        }
    }

    /// How Perl reads `meth Class(ARGS)`: as `Class->meth(ARGS)`, as the
    /// call `meth(Class(ARGS))` (`None`), or as one of the two only the
    /// index can pick. Perl decides while compiling the statement (toke.c
    /// `intuit_method`), from what it knows by then: a sub named `Class`
    /// makes it a function call; a verb that is no sub, a method call; a
    /// verb that is a sub, a method call only where `Class` is a package.
    /// A bare `use` before the site may have exported either word, and
    /// whether a package the file never names exists is the whole
    /// program's to say, so such a site holds both readings
    /// (`Question::IndirectCall`).
    pub(super) fn indirect_reading(&self, node: Node<'a>) -> Option<IndirectReading<'a>> {
        let io = crate::cst::indirect_object_call(node, self.source)?;
        if self.is_indirect_object_filehandle_call(node) {
            return None;
        }
        let at = node.start_position();
        let method = io.method.utf8_text(self.source).ok()?;
        let class = io.class.utf8_text(self.source).ok()?;
        // `import Foo LIST` is `Foo->import(LIST)` even where this package
        // took an `import` of its own from Exporter: `Foo` is loaded by then.
        let imports = method == crate::model::conventions::IMPORT_SUB;
        if (crate::model::builtins::is_builtin(method) && !imports)
            || crate::model::builtins::is_builtin(class)
            || self.sub_declared_before(class, at)
        {
            return None;
        }
        if imports {
            return Some(IndirectReading::Method(io));
        }
        let class_named = self.imports.iter().any(|i| i.span.start < at && i.module_name == class)
            || self.symbols.iter().any(|s| {
                s.span.start < at && s.name == class && matches!(s.kind, SymKind::Package | SymKind::Class)
            });
        let verb_is_sub = self.sub_declared_before(method, at);
        let exporters: Vec<crate::model::file_analysis::Import> = self
            .imports
            .in_scope(self.import_scope_at(at).parsed_before(at))
            .filter(|i| i.needs_surface())
            .map(|i| (*i).clone())
            .collect();
        if exporters.is_empty() && (!verb_is_sub || class_named) {
            return Some(IndirectReading::Method(io));
        }
        Some(IndirectReading::Held(
            io,
            crate::model::file_analysis::IndirectSite {
                verb: method.to_string(),
                class: class.to_string(),
                verb_is_sub,
                class_named,
                exporters,
            },
        ))
    }

    /// The method reading the refs of an indirect-object site take: the
    /// settled one, or a held site's reading without the index.
    pub(super) fn indirect_method_call(&self, node: Node<'a>) -> Option<crate::cst::IndirectObjectCall<'a>> {
        match self.indirect_reading(node)? {
            IndirectReading::Method(io) => Some(io),
            IndirectReading::Held(io, site) => site.class_named.then_some(io),
        }
    }

    /// An indirect-object call is a method call on its class: the same
    /// `MethodCall` ref, receiver and arguments `Class->meth(ARGS)` mints, so
    /// typing, navigation and diagnostics read one shape.
    pub(super) fn visit_indirect_method_call(&mut self, node: Node<'a>, io: crate::cst::IndirectObjectCall<'a>) {
        let (Ok(method), Ok(class)) = (io.method.utf8_text(self.source), io.class.utf8_text(self.source)) else {
            return;
        };
        let (method, class) = (method.to_string(), class.to_string());
        if method == crate::model::conventions::IMPORT_SUB {
            self.record_import_call(node, io.class, io.arguments);
        }
        let class_span = node_to_span(io.class);
        let args: Vec<Node<'a>> = match io.arguments {
            Some(a) if crate::cst::is_list_literal(a) => crate::cst::NodeExt::elements(&a).collect(),
            Some(a) => vec![a],
            None => Vec::new(),
        };
        self.push_invocant_class(class_span, class.clone());
        let operands = self.call_operands(&args);
        let idx = self.refs.len();
        self.add_ref(
            RefKind::MethodCall {
                invocant: crate::model::conventions::Invocant::assume_canonical(class.clone()),
                invocant_span: Some(class_span),
                method_name_span: node_to_span(io.method),
                member_op: None,
                named_by_string: false,
                constructs: false,
            },
            node_to_span(node),
            method.clone(),
            AccessKind::Read,
        );
        self.method_call_args.insert(idx, operands);
        self.call_refs.entry(node.id()).or_default().push(idx);
        self.record_call_site(node, idx, io.arguments);
        self.add_ref(RefKind::PackageRef, class_span, class.clone(), AccessKind::Read);
        if let Some(a) = io.arguments {
            self.queue_node(a);
        }
    }

    /// Mint a `MethodCall` ref's call site as a fact on its call node, in
    /// whichever parse holds it.
    fn record_call_site(
        &mut self,
        call: Node<'a>,
        ref_idx: usize,
        args: Option<Node<'a>>,
    ) {
        if let Some(id) = self.syntax.lift(call).map(|n| n.id()) {
            self.call_sites.push((id, CallSite { ref_idx, args }));
        }
        if let Some(demand) = self.call_demand(call) {
            self.method_call_demand.insert(ref_idx, demand);
        }
    }

    pub(super) fn visit_method_call(&mut self, node: Node<'a>) {
        use crate::cst::NodeExt;
        let call = crate::cst::MethodCall::cast(node)
            .expect("visit_node dispatches method_call_expression here");
        let method_node = call.method();
        let method_name = method_node
            .and_then(|n| n.text(self.source))
            .map(|s| s.to_string());
        // A fully-qualified call (`$o->Foo::Bar::m`) keeps the full path in
        // `target_name` but narrows the renamable span to the `m` tail (rule
        // #7), mirroring FunctionCall — so rename rewrites only the method.
        let method_name_span = match (method_node, method_name.as_deref()) {
            (Some(n), Some(name)) => crate::cst::fq_tail_span(n, name),
            _ => node.span(),
        };
        let invocant_node = call.invocant();
        // Canonical sigiled name for variable invocants (`${sner}` records
        // as `$sner`) so downstream bag lookups hit the variable's key; raw
        // text for everything else.
        let invocant_text = invocant_node.and_then(|n| {
            crate::cst::canonical_var_name(n, self.source)
                .or_else(|| n.text(self.source).map(|s| s.to_string()))
        });
        let receiver_place = invocant_node.and_then(|n| self.place_subject(n));
        let token_class = invocant_node.and_then(|n| self.token_class(n));
        let invocant = invocant_text.as_ref().map(|s| {
            // THE canonical producer for ref invocants: varname spelling
            // normalized above, a token naming a class resolved to it here.
            if let Some(class) = token_class.clone() {
                crate::model::conventions::Invocant::assume_canonical(class)
            } else if let Some(place) = receiver_place.clone() {
                crate::model::conventions::Invocant::Place {
                    name: crate::model::conventions::InvocantName::assume_canonical(s),
                    place: Box::new(place),
                }
            } else {
                crate::model::conventions::Invocant::assume_canonical(s)
            }
        });
        // The receiver's span: the call's value reads the receiver's
        // `Expr` witness through it at query time.
        let invocant_span = invocant_node.map(|n| n.span());

        let args = self.extract_call_args(node);
        let args_node = node.field(Field::Arguments);
        if let Some(inv) = invocant_node {
            self.emit_invocant_witness(inv);
        }
        let operands = self.call_operands(&args);

        if let Some(ref name) = method_name {
            // Dynamic method dispatch: $self->$method() — resolve $method if known
            if name.starts_with('$') {
                // Record the dynamic-dispatch site regardless of whether
                // const-folding resolves it: folding is best-effort, so the
                // dispatched method may still be invisible to the static graph.
                // The heatmap's dead-code pass reads this as a soundness gate.
                self.dynamic_dispatch_sites = self.dynamic_dispatch_sites.saturating_add(1);
                if let Some(resolved) = self.resolve_constant_strings(name, node) {
                    // The call token is the `$m` read, not a name literal — its
                    // rewrite target is the source string the fold came from. Only
                    // a single-literal binding has one unambiguous source span.
                    let folded_src = (resolved.len() == 1)
                        .then(|| self.constant_string_source(name, node))
                        .flatten();
                    for rname in resolved {
                        let idx = self.refs.len();
                        self.add_ref(
                            RefKind::MethodCall {
                                invocant: invocant.clone().unwrap_or_default(),
                                invocant_span,
                                method_name_span,
                                member_op: None,
                                named_by_string: false,
                                constructs: false,
                            },
                            node_to_span(node),
                            rname,
                            AccessKind::Read,
                        );
                        self.refs[idx].folded_from = folded_src;
                        self.method_call_args.insert(idx, operands.clone());
                        self.call_refs.entry(node.id()).or_default().push(idx);
                        self.record_call_site(node, idx, args_node);
                    }
                }
            } else {
                let idx = self.refs.len();
                self.add_ref(
                    RefKind::MethodCall {
                        invocant: invocant.clone().unwrap_or_default(),
                        invocant_span,
                        method_name_span,
                        member_op: None,
                        named_by_string: false,
                        constructs: false,
                    },
                    node_to_span(node),
                    name.clone(),
                    AccessKind::Read,
                );
                self.method_call_args.insert(idx, operands.clone());
                self.call_refs.entry(node.id()).or_default().push(idx);
                self.record_call_site(node, idx, args_node);

                // Runtime-exporter setup in method-call form:
                // `Moose::Exporter->setup_import_methods(...)`,
                // `__PACKAGE__->add_type({ name => 'X' })`. The invocant
                // package isn't load-bearing (Type::Library subclasses inherit
                // `add_type`), so gate on the enclosing package having `use`d
                // the relevant exporter — otherwise an unrelated
                // `$x->add_type(...)` would pollute `export_ok`.
                if matches!(name.as_str(), "setup_import_methods" | "add_type")
                    && self.package_uses_moose_exporter_or_type_library()
                {
                    if let Some(args) = node.field(Field::Arguments) {
                        self.detect_exporter_setup_call(name, args);
                    }
                }

                if name == crate::model::conventions::IMPORT_SUB {
                    if let Some(class) = invocant_node {
                        self.record_import_call(node, class, args_node);
                    }
                }

                // `__PACKAGE__->source_name('X')` overrides this result
                // class's DBIC source moniker (default = class basename).
                // Class-level call only; the string arg is the moniker.
                if name == "source_name" {
                    let pkg_receiver =
                        node.field(Field::Invocant).is_some_and(|inv| self.names_current_package(inv));
                    if pkg_receiver {
                        if let Some(args) = node.field(Field::Arguments) {
                            if let Some(sn) = self.first_string_literal_arg(args) {
                                self.dbic_source_name = Some(sn);
                            }
                        }
                    }
                }

                // `recv->resultset('Foo')` is closed under syntax: push the
                // `Parametric` type at the call's `Expression(refidx)`, and
                // mark the ref so `emit_method_call_return_edges` skips its
                // standard `Edge(Member)` — that edge would resolve to
                // plain `resultset` and mask the row-class arg.
                if let Some(re) = self.extract_resultset_parametric(node) {
                    self.parametric_emitted_refs.insert(idx);
                    let r_span = self.refs[idx].span;
                    self.push_witness(crate::model::witnesses::Witness {
                        attachment: crate::model::witnesses::WitnessAttachment::Expression(
                            crate::model::witnesses::RefIdx(idx as u32),
                        ),
                        source: crate::model::witnesses::WitnessSource::Builder(
                            "parametric_resultset".into(),
                        ),
                        payload: match re {
                            crate::model::witnesses::ReturnExpr::Concrete(t) => {
                                crate::model::witnesses::WitnessPayload::InferredType(t)
                            }
                            re => crate::model::witnesses::WitnessPayload::ReturnExpr(re),
                        },
                        span: r_span,
                    });
                }
            }
        }

        // Bareword invocant that's really a function call (`app->routes`
        // where `app` is a plugin-emitted Sub returning Mojolicious).
        // The wider MethodCall ref covers the whole `app->routes` span,
        // so cursor-on-`app` currently lands on a ref that describes
        // `routes` — no semantic token on the bareword, no hover/gd
        // targeting the sub itself. Emitting a narrower FunctionCall
        // ref at the bareword span makes ref_at prefer it (innermost
        // wins), which lets the existing FunctionCall paths (semantic
        // tokens, hover, gd) light up the bareword as the call it is.
        if let Some(inv_node) = invocant_node {
            if matches!(inv_node.kind_of(), Kind::Bareword | Kind::Package) {
                if let Ok(bw_text) = inv_node.utf8_text(self.source) {
                    // Find the matching sub and capture its package so
                    // the FunctionCall ref's `resolved_package` points
                    // at the real definer — otherwise find_definition
                    // and hover_info's package-scoped match miss it.
                    let matched_pkg = self.symbols.iter().find_map(|s| {
                        if s.name != bw_text { return None; }
                        if !matches!(s.kind, SymKind::Sub | SymKind::Method) { return None; }
                        Some(s.package.clone())
                    });
                    if let Some(pkg) = matched_pkg {
                        self.add_bound_ref(
                            RefKind::FunctionCall,
                            node_to_span(inv_node),
                            bw_text.to_string(),
                            AccessKind::Read,
                            pkg.map(|package| {
                                crate::model::file_analysis::RefBinding::Function { package }
                            }),
                        );
                    } else {
                        // Class-name invocant (`Foo->bar`): the bareword is a
                        // package, not a local sub. Emit a narrower PackageRef
                        // at the invocant span so cursor-on-`Foo` resolves to
                        // the `package Foo` decl (local via find_package_or_class_in,
                        // cross-file via the module index) exactly like `use Foo`,
                        // instead of falling through to the wider MethodCall ref
                        // that describes `bar`. ref_at prefers the narrower span,
                        // so the `bar` method-token goto-def (NAV-A) is untouched.
                        // `Foo::Bar::->new` spells the class with a trailing
                        // `::`; the reference is to `Foo::Bar`.
                        let class = bw_text.strip_suffix(crate::model::conventions::PERL_SEP).unwrap_or(bw_text);
                        let mut span = node_to_span(inv_node);
                        if class.len() < bw_text.len() && span.start.row == span.end.row {
                            span.end.column -= bw_text.len() - class.len();
                        }
                        self.add_ref(
                            RefKind::PackageRef,
                            span,
                            class.to_string(),
                            AccessKind::Read,
                        );
                    }
                }
            }
        }

        // DBIC accessor synthesis: __PACKAGE__->add_columns(...), ->has_many(...), etc.
        let is_pkg_call = invocant_node.is_some_and(|n| self.names_current_package(n));
        if is_pkg_call {
            if let Some(ref name) = method_name {
                // load_components / load_own_components — register components
                // as parents for method resolution. Works for any class (DBIC,
                // Catalyst, etc.) — components are mixins. `load_own_components`
                // resolves bare names against the CURRENT package's namespace;
                // `load_components` against `DBIx::Class`.
                if name == "load_components" {
                    self.visit_load_components(node, "DBIx::Class");
                } else if name == "load_own_components" {
                    if let Some(pkg) = self.current_package.clone() {
                        self.visit_load_components(node, &pkg);
                    }
                }
                // DBIC column/relationship synthesis lives in the `dbic`
                // plugin (`ClassIsa("DBIx::Class")`), fed `ctx.arg_names`.
                // Class::Accessor::Grouped accessor synthesis. Not DBIC-gated:
                // any package can `use parent 'Class::Accessor::Grouped'`. The
                // call shape is the signal — `mk_*_accessors('group', @names)`
                // (first arg is the group, the rest are accessor names) and
                // `mk_classdata('name')` (single name).
                self.visit_group_accessors(node, name);
            }
        }

        // Even-position stringy args become `HashKeyAccess` refs bound
        // to their call (`emit_method_call_arg_keys`, post-walk); whose
        // keys they are is read off the call at query time.

        // Trigger-independent manifest recording (dispatch verbs,
        // module loads). Runs for every method call, gated cheaply by
        // the per-verb manifest probe inside each recorder — no arg
        // extraction happens for non-manifest verbs.
        if let Some(ref name) = method_name {
            self.record_provisional_dispatch(name, node, invocant_node);
            self.record_plugin_loads(name, node, invocant_node);
        }

        self.record_setter_write(node);
        self.queue_children(node);
    }

    /// Class::Accessor::Grouped accessor synthesis. The `mk_group_*_accessors`
    /// family takes a leading group name and then a list of accessor names
    /// (strings / barewords / qw lists); `mk_classdata` is just a name list.
    /// We synthesize a stub `Method` symbol per accessor name — same as DBIC
    /// `add_columns`. The accessor-name list is the authoritative source.
    pub(super) fn visit_group_accessors(&mut self, node: Node<'a>, method_name: &str) {
        let skip_first = match method_name {
            "mk_group_accessors"
            | "mk_group_ro_accessors"
            | "mk_group_rw_accessors"
            | "mk_group_wo_accessors" => true,
            "mk_classdata" | "mk_classaccessor" => false,
            _ => return,
        };
        let Some(args) = node.field(Field::Arguments) else { return };
        let arg_nodes: Vec<Node> = match crate::cst::literal_shape(args) {
            Some(LiteralShape::List) => crate::cst::NodeExt::elements(&args).collect(),
            // Single bare arg, e.g. `mk_classdata('config')`.
            _ => vec![args],
        };

        let mut names: Vec<(String, Span)> = Vec::new();
        for child in arg_nodes.iter().skip(skip_first as usize) {
            match (crate::cst::literal_shape(*child), child.kind_of()) {
                (Some(LiteralShape::Str), _) => {
                    if let Some(value) = crate::cst::string_value(*child, self.source) {
                        names.push(value);
                    }
                }
                (None, Kind::Bareword | Kind::AutoquotedBareword) => {
                    if let Ok(text) = child.utf8_text(self.source) {
                        names.push((text.to_string(), node_to_span(*child)));
                    }
                }
                (Some(LiteralShape::Qw | LiteralShape::ArrayRef), _) => {
                    self.extract_array_attr_names(*child, &mut names);
                }
                _ => {}
            }
        }

        self.emit_class_accessor_symbols(node, &names);
    }

    /// Synthesize a stub class-data `Method` symbol per `(name, selection-span)`.
    /// Shared by `visit_group_accessors` (direct `mk_*` call args) and the
    /// statement-modifier loop path (`mk_classdata($_) for qw/.../`); `def_node`
    /// anchors the definition span (the call), each name carries its own select
    /// span so rename/goto land on the source token.
    pub(super) fn emit_class_accessor_symbols(&mut self, def_node: Node<'a>, names: &[(String, Span)]) {
        for (name, sel_span) in names {
            self.add_symbol(
                name.clone(),
                SymKind::Method,
                node_to_span(def_node),
                *sel_span,
                SymbolDetail::Sub {
                    params: vec![ParamInfo {
                        name: "$val".into(),
                        default: None,
                        pass: ParamPass::Positional,
                        key: None, is_invocant: false,
                    binding_site: None,
                    }],
                    is_method: true,
                    doc: None,
                    opaque_return: false,
                    is_constant: false,
                    lexical: false,
                    returns_own_keys: false,
                },
            );
        }
    }

    /// Each constant key a hash slice names is a key access on the hash it
    /// slices, as `$h{k}` is: `@args{qw(timeout retries)}` reads two.
    pub(super) fn visit_hash_slice(&mut self, node: Node<'a>) {
        let Some((base, keys)) = crate::cst::hash_slice_keys(node, self.source) else { return };
        let var_text = crate::cst::canonical_container_name(self.syntax, base, self.source)
            .or_else(|| {
                let operand = if base.is(Kind::Scalar) { Some(base) } else { crate::cst::deref_operand(base) };
                operand.filter(|o| o.is(Kind::Scalar)).and_then(|o| o.utf8_text(self.source).ok()).map(str::to_string)
            })
            .unwrap_or_default();
        let access = self.determine_access(node);
        for (key, span) in keys {
            self.add_ref(RefKind::HashKeyAccess { var_text: var_text.clone(), dies_on_undef: false, literal: false }, span, key, access);
        }
    }

    pub(super) fn visit_hash_element(&mut self, node: Node<'a>) {
        // Infer HashRef on the operand variable (e.g. $x in $x->{key})
        self.infer_deref_type(node, crate::model::witnesses::RefRep::Hash);

        // Record the hash variable access. Container form (`$h{k}`,
        // grammar field `hash:`) reads `%h`, not scalar `$h` — use the
        // canonical name so the key ref, the shape witness, and the
        // KeyWrite all key the same variable.
        let var_text = match node.field(Field::Hash) {
            Some(c) => crate::cst::canonical_container_name(self.syntax, c, self.source)
                .or_else(|| self.get_hash_var_from_element(node)),
            None => self.get_hash_var_from_element(node),
        };

        // Distinguish read vs write by asking determine_access on the
        // element node itself — `$self->{k} = ...` has this element as
        // the LHS of an assignment, so the grandparent check returns
        // Write. Needed for invocant mutations.
        let element_access = if self.record_positional_element_write(node) {
            AccessKind::Write
        } else if self.on_write_path(node) {
            // A level on a write's path is autovivified: it fills the key
            // only while it holds nothing (`$m{a}{b} = 1` makes `a`), and is
            // never a read the key may miss.
            AccessKind::WriteIfUnset
        } else {
            self.determine_access(node)
        };

        // READ drills get their Projected witness here, not only when
        // an enclosing assignment/invocant emitter happens to reach
        // them — a bare-statement `cfg()->{k};` is still a drill the
        // expression-base diagnostic must see. Writes stay
        // witness-less: a write extends the producer's shape, it isn't
        // a typo to hint on.
        if element_access != AccessKind::Write {
            self.emit_expr_witness(node);
        }

        // A method-call container (`$obj->get_config->{host}`) has no
        // variable identity to anchor the key on: its key is bound to the
        // call by the `emit_chained_hash_key_refs` pass, once the call's
        // ref exists. Emit here only for the variable-container shape.
        let container_is_method_call = node
            .named_child(0)
            .map(|c| c.is(Kind::MethodCallExpression))
            .unwrap_or(false);

        // An arrow access through a plain variable is a deref site: through
        // its key ref, or, with no static key to ref, its own site — kept
        // only where it can die, since without a ref it feeds nothing else.
        let arrow_receiver =
            crate::cst::element_deref_base(node).filter(|b| crate::cst::is_plain_scalar(*b));
        let dies_on_undef = arrow_receiver.is_some()
            && self.deref_dies_on_undef(node, &crate::model::file_analysis::DerefForm::HashKey);

        // Record the key access
        let mut key_ref = false;
        if !container_is_method_call {
            if let Some(key_node) = node.field(Field::Key) {
                if let Some((key_text, is_dynamic)) = self.extract_key_text(key_node) {
                    if !is_dynamic {
                        // Grouped in post-pass (`group_lexical_hash_keys`); owned at query (`key_owner`).
                        self.add_ref(
                            RefKind::HashKeyAccess {
                                var_text: var_text.clone().unwrap_or_default(),
                                dies_on_undef,
                                literal: false,
                            },
                            node_to_span(key_node),
                            key_text,
                            element_access,
                        );
                        key_ref = true;
                        let minted = self.refs.len() - 1;
                        self.element_key_refs.insert(node.id(), minted);
                        if let Some(held) = crate::cst::nth_element(node, 0).filter(|c| c.is(Kind::HashElementExpression)) {
                            self.element_value_keys.push((minted, held.id()));
                        }
                    }
                }
            }
        }
        if let (Some(receiver), false, true) = (arrow_receiver, key_ref, dies_on_undef) {
            self.record_arrow_deref(node, receiver, crate::model::file_analysis::DerefForm::HashKey);
        }

        // Visit children for the container variable ref
        self.queue_children(node);
    }

    pub(super) fn visit_anon_hash(&mut self, node: Node<'a>) {
        // Detect bless context for hash key ownership
        let owner = self.detect_anon_hash_owner(node);

        // Collect hash-literal keys as HashKeyDef symbols
        if let Some(ref owner) = owner {
            let keys = self.collect_pair_keys(node, owner);
            // A blessed hash's keys are instance slots of the class — the same
            // `$self->{key}` slots a Moo `has` mints an `InternalKey` for
            // (rule #9: provenance — bless key → internal hash key). Emit the
            // projection so rename/references from the constructor key reach
            // the `Class(C)`-owned `$self->{key}` accesses via the group's
            // `InternalHashKey` member. A `return { ... }` hash is NOT instance
            // slots (its keys are the sub's return shape, consumed `Sub`-owned),
            // so only the bless context mints this.
            // The slots are the BLESSED class's: `bless {…}, 'Other'` in a
            // `C` method makes `Other` instances, never `C` ones.
            if let HashKeyOwner::Sub { package: Some(enclosing), .. } = owner {
                if let Some(bless) = self.blessing_call(node) {
                    let class = match self.extract_call_args(bless).get(1) {
                        Some(arg) => self.bless_class_spelled(*arg).unwrap_or_else(|| enclosing.clone()),
                        None => enclosing.clone(),
                    };
                    for key in keys {
                        self.attr_projections.push(crate::model::file_analysis::AttrProjection {
                            class: class.clone(),
                            attr: key,
                            kind: crate::model::file_analysis::AttrProjectionKind::InternalKey,
                        });
                    }
                }
            }
        }

        self.record_literal_slot_writes(node);
        self.queue_children(node);
    }

    /// A call of a member by name with one argument (`$o->app($x)`) stores
    /// that argument where the member's slot is kept, if the member is a
    /// slot's accessor: the write is filed under the callable's name, and
    /// only a declared accessor reads it (`slot_getter_return`), so a call
    /// of any other method stores nothing anyone reads.
    fn record_setter_write(&mut self, node: Node<'a>) {
        let call = crate::cst::MethodCall::cast(node).expect("visit_method_call's node");
        let Some(name) = call.method().filter(|m| m.is(Kind::Method) && m.elements().next().is_none()).and_then(|m| m.utf8_text(self.source).ok()) else {
            return;
        };
        let crate::model::conventions::MethodToken::Bare(name) = crate::model::conventions::MethodToken::parse(name) else { return };
        let name = name.to_string();
        let args = self.extract_call_args(node);
        let ([value], Some(invocant)) = (args.as_slice(), call.invocant()) else { return };
        let value = *value;
        self.emit_expr_witness(value);
        let object = self.object_edge(invocant);
        self.setter_writes.push((name, node_to_span(node), node_to_span(value), object));
    }

    /// A hash literal that becomes an object writes each of its pairs to
    /// the object's slots, the same as `$obj->{k} = v`: one blessed where it
    /// stands writes the bless's value, one assigned to a variable writes
    /// the variable (a hash built and then blessed is the object it
    /// becomes). Which class the object is is the reader's to decide.
    fn record_literal_slot_writes(&mut self, node: Node<'a>) {
        use crate::model::witnesses::WitnessAttachment;
        let Some(parent) = self.syntax.parent(node) else { return };
        let object = if let Some(bless) = self.blessing_call(node).filter(|b| {
            self.extract_call_args(*b).first().map(|a| crate::cst::peel_groups(*a).byte_range()) == Some(node.byte_range())
        }) {
            WitnessAttachment::Expr(node_to_span(bless))
        } else if parent.is(Kind::AssignmentExpression)
            && parent.field(Field::Right).map(|r| r.byte_range()) == Some(node.byte_range())
        {
            let Some(left) = parent.field(Field::Left) else { return };
            let var = if left.is(Kind::VariableDeclaration) { left.field(Field::Variable) } else { Some(left) };
            let Some(var) = var.filter(|v| crate::cst::is_plain_scalar(*v)) else { return };
            let Ok(name) = var.utf8_text(self.source) else { return };
            let root = self.binding_key_here(name, parent.end_position());
            if !matches!(root, crate::model::file_analysis::Binding::Lexical(_)) {
                return;
            }
            WitnessAttachment::Place(Box::new(crate::model::file_analysis::Place { root, path: Vec::new() }))
        } else {
            return;
        };
        for (key, value) in crate::cst::pairs(node, self.source) {
            let Some((key, key_span)) = self.defined_key(&key) else { continue };
            // The slot write files only a typed value, and the walk reaches
            // this value after the literal; emitting is idempotent per span.
            if let crate::cst::Element::Node(v) = value {
                self.emit_expr_witness(v);
            }
            let value = self.element_value_span(&value);
            self.literal_slot_writes.push((key, key_span, value, object.clone()));
        }
    }

    /// The `bless` call this anon-hash node is the operand of (within 5
    /// ancestors). Mirrors `detect_anon_hash_owner`'s bless branch — bless
    /// keys are instance slots; `return { ... }` keys are not.
    pub(super) fn blessing_call(&self, anon_hash: Node<'a>) -> Option<Node<'a>> {
        let mut ancestor = self.syntax.parent(anon_hash);
        for _ in 0..5 {
            let a = ancestor?;
            if self.is_bless_call(a) {
                return Some(a);
            }
            ancestor = self.syntax.parent(a);
        }
        None
    }

    /// `recv->resultset('Foo')` → `Parametric(ResultSet { base,
    /// row })`, the row a `RowSource::Class` when `Foo` is a package
    /// name and a `RowSource::Moniker` otherwise. `base` is discovered via the
    /// `<NS>::Result::<X>` ↔ `<NS>::ResultSet::<X>` convention if
    /// that class exists in this file; otherwise falls back to
    /// `DBIx::Class::ResultSet` (the universal DBIC default that
    /// runtime DBIC creates dynamically when no custom resultset
    /// class is defined). The fallback hardcode is core-resident
    /// for now — the DBIC plugin (queued, see
    /// `docs/prompt-dbic-as-plugin.md`) will own it once the port
    /// lands.
    ///
    /// First arg must be a string literal — a non-literal
    /// (variable, computed) means the row class is dynamic and
    /// we don't claim.
    pub(super) fn extract_resultset_parametric(&mut self, node: Node<'a>) -> Option<crate::model::witnesses::ReturnExpr> {
        use crate::model::file_analysis::ParametricType;
        use crate::model::witnesses::ReturnExpr;
        if !node.is(Kind::MethodCallExpression) {
            return None;
        }
        let method = node.field(Field::Method)?;
        let mtext = method.utf8_text(self.source).ok()?;
        // `recv->resultset('Foo')` — row class from the string arg.
        if mtext == "resultset" {
            let args = node.field(Field::Arguments)?;
            let row_name = self.first_string_or_constfold_arg(args)?;
            let base = self
                .discover_resultset_class(&row_name)
                .unwrap_or_else(|| "DBIx::Class::ResultSet".to_string());
            let names_class = crate::model::conventions::split_qualified(
                &row_name,
                &crate::model::conventions::PERL_SPELLINGS,
            )
            .0
            .is_some()
                || self.symbols.iter().any(|s| {
                    s.name == row_name && matches!(s.kind, SymKind::Package | SymKind::Class)
                });
            if names_class {
                let row = crate::model::file_analysis::RowSource::Class(row_name);
                return Some(ReturnExpr::Concrete(InferredType::Parametric(ParametricType::ResultSet { base, row })));
            }
            // A moniker is scoped to the schema the receiver is, which
            // another file may type: read at query time.
            let invocant = node.field(Field::Invocant)?;
            self.emit_expr_witness(invocant);
            return Some(ReturnExpr::Operator(crate::model::witnesses::ParametricOp::MonikerRows {
                base,
                moniker: row_name,
                schema: Box::new(ReturnExpr::Of(crate::model::witnesses::WitnessAttachment::Expr(node_to_span(invocant)))),
            }));
        }
        None
    }

    /// Like `first_string_literal_arg` but additionally const-folds
    /// a scalar arg (`$sner` where `my $sner = 'Foo'` exists in
    /// scope). Used by `extract_resultset_parametric` so
    /// `$schema->resultset($sner)` types the same as
    /// `$schema->resultset('Foo')` when `$sner` is a known
    /// compile-time constant. Multi-value const-folding (a scalar
    /// that resolves to multiple strings) bails — Parametric's
    /// `row` is a single class, not a sum type yet.
    pub(super) fn first_string_or_constfold_arg(&self, args: Node<'a>) -> Option<String> {
        if let Some(s) = self.first_string_literal_arg(args) {
            return Some(s);
        }
        // Try the first arg as a `scalar` node with const-foldable
        // value. Same one-level unwrap rule as the literal helper.
        let arg_node = match (crate::cst::literal_shape(args), args.kind_of()) {
            (None, Kind::Scalar) => Some(args),
            (Some(LiteralShape::List), _) => crate::cst::nth_element(args, 0),
            _ => None,
        }?;
        if !arg_node.is(Kind::Scalar) {
            return None;
        }
        let var_text = arg_node.utf8_text(self.source).ok()?;
        let folded = self.resolve_constant_strings(var_text, arg_node)?;
        // Single-value fold only — multi-value (loop variable that
        // takes several strings) doesn't have a single row class to
        // emit. Future sum-types work could lift this.
        if folded.len() == 1 {
            folded.into_iter().next()
        } else {
            None
        }
    }

    /// Discover the resultset class for a given row class via the
    /// `<NS>::Result::<X>` ↔ `<NS>::ResultSet::<X>` convention.
    /// Returns `Some(class)` only when the discovered class is
    /// declared in the file's symbols (`SymKind::Package` or
    /// `SymKind::Class`). Cross-file discovery (looking up
    /// `<NS>::ResultSet::<X>` in `module_index`) is queued with
    /// the DBIC plugin port — most projects keep the row class
    /// and resultset class in sibling files of the same dist,
    /// so this in-file discovery covers the common case until
    /// the plugin lands.
    pub(super) fn discover_resultset_class(&self, row_class: &str) -> Option<String> {
        if !row_class.contains("::Result::") {
            return None;
        }
        let candidate = row_class.replacen("::Result::", "::ResultSet::", 1);
        let exists = self.symbols.iter().any(|s| {
            s.name == candidate
                && matches!(s.kind, SymKind::Package | SymKind::Class)
        });
        if exists { Some(candidate) } else { None }
    }

    /// First named child of a call-arg node that's a string literal,
    /// returning its content. Returns None for non-literal first
    /// args (variables, computed expressions). Shared between the
    /// resultset emission and any future parametric-by-literal
    /// emission rule.
    pub(super) fn first_string_literal_arg(&self, args: Node<'a>) -> Option<String> {
        // Single-arg method calls land here with `args` itself a
        // `string_literal` node (no surrounding paren / list
        // expression). Multi-arg calls wrap in
        // `list_expression`/`parenthesized_expression`. Handle the
        // bare-string case first, then recurse into wrappers.
        match crate::cst::literal_shape(args) {
            Some(LiteralShape::Str) => {
                return crate::cst::string_content_text(args, self.source);
            }
            Some(LiteralShape::List) => {
                let child = crate::cst::nth_element(args, 0)?;
                return match crate::cst::literal_shape(child) {
                    Some(LiteralShape::Str) => crate::cst::string_content_text(child, self.source),
                    Some(LiteralShape::List) => self.first_string_literal_arg(child),
                    _ => None,
                };
            }
            _ => {}
        }
        None
    }
}

/// An indirect-object site's reading, when it may be a method call.
pub(super) enum IndirectReading<'a> {
    /// `Class->meth(ARGS)`, settled by what the file says before the site.
    Method(crate::cst::IndirectObjectCall<'a>),
    /// Either reading; the index decides.
    Held(crate::cst::IndirectObjectCall<'a>, crate::model::file_analysis::IndirectSite),
}
