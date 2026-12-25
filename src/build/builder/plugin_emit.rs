//! Plugin dispatch at walk time: `on_use` fan-out, provisional dispatch
//! recording, and `apply_emit_action` — the one sink for plugin emissions.

use super::*;

impl<'a> Builder<'a> {
    /// Run every applicable plugin's `on_use` hook. Used for
    /// `use` statements that autoimport a fixed verb set (Mojolicious::Lite,
    /// Dancer2, etc.) — plugins emit an `Import` row of keywords for the
    /// `use`d module, so the verbs bind like any imported name.
    ///
    /// `on_use` bypasses the normal trigger filter: every plugin sees
    /// every use. The plugin checks the module name itself. This is
    /// because `use` statements are the *place where* triggers become
    /// true for a package — the UsesModule("X") trigger wouldn't match
    /// at the exact statement that introduces X.
    pub(super) fn dispatch_use_plugins(&mut self, ctx: plugin::UseContext) {
        if self.plugins.is_empty() { return; }
        let actions: Vec<(String, plugin::EmitAction)> = self.plugins
            .all()
            .flat_map(|p| {
                let id = p.id().to_string();
                p.on_use(&ctx).into_iter().map(move |a| (id.clone(), a))
            })
            .collect();
        for (plugin_id, action) in actions {
            self.apply_emit_action(plugin_id, action);
        }
    }

    /// The row a `use` of `module` lands as for the `keywords` it installs
    /// into `package`.
    pub(super) fn push_keyword_row(&mut self, module: String, keywords: Vec<String>, span: Span, package: String) {
        let symbols = keywords
            .into_iter()
            .map(|k| {
                let names_at = self.keyword_names_at(&module, &k);
                ImportedSymbol::keyword(k, names_at)
            })
            .collect();
        self.imports.push(Import::new(module, symbols, span, package));
    }

    /// Where a keyword `module` installs takes its names among a call's
    /// values, when a plugin's `input_keys()` states it
    /// (`#{ names_after: 1 }` on `Sub{Moo, has}`).
    fn keyword_names_at(&self, module: &str, keyword: &str) -> Option<u32> {
        use crate::build::plugin::OverrideTarget;
        self.plugins.input_keys().find_map(|entry| match (&entry.slot.target, entry.slot.place) {
            (OverrideTarget::Sub { package: Some(p), name }, crate::model::file_analysis::SlotPlace::NamesAfter(n))
                if p == module && name == keyword =>
            {
                Some(n)
            }
            _ => None,
        })
    }

    /// Record a provisional dispatch when a method call matches a plugin
    /// `dispatch_verbs()` declaration. The receiver isa check happens later,
    /// at query time, against the cross-file-resolved receiver class — here
    /// we just capture the candidate (name + span + the receiver
    /// expression, if any). Trigger-independent: keyed off the global verb
    /// manifest, not the file's `use`s, so a `$minion->enqueue('T')` in a
    /// plain class is captured the same as one in a Mojo app.
    pub(super) fn record_provisional_dispatch(
        &mut self,
        method: &str,
        node: Node<'a>,
        invocant_node: Option<Node<'a>>,
    ) {
        let Some(verbs) = self.dispatch_manifest.get(method).cloned() else { return };
        for verb in verbs {
            self.record_dispatch_of(&verb, node, invocant_node);
        }
    }

    fn record_dispatch_of(&mut self, verb: &plugin::DispatchVerb, node: Node<'a>, invocant_node: Option<Node<'a>>) {
        let Some((class, method)) = verb.slot.method() else { return };
        let args_flat = self.flat_call_args(self.extract_call_args(node));
        let named: Vec<(String, Span)> = super::extract::args_at(&args_flat, verb.slot.place)
            .map(|(_, arg)| self.arg_info_for(arg))
            .filter_map(|info| Some((info.string_value.filter(|name| !name.is_empty())?, info.span)))
            .collect();
        if named.is_empty() {
            return;
        }
        let receiver = invocant_node.map(|n| {
            self.emit_expr_witness(n);
            node_to_span(n)
        });
        let call_span = node_to_span(node);
        // Gate the candidate on the verb's class: the inner
        // payload is unreadable until a receiver isa-resolves at query time.
        for (name, span) in named {
            self.provisional_dispatches.push(crate::model::file_analysis::ReceiverGated::new(
                class.to_string(),
                crate::model::file_analysis::DispatchCandidate {
                    name,
                    span,
                    dispatcher: method.to_string(),
                    owner_class: verb.owner.clone(),
                    receiver,
                    call_span,
                    qualifier: None,
                },
            ));
        }
    }

    /// A plugin `MethodCallRef`'s receiver as the model holds it. Only a
    /// class the plugin names is a class the build knows; a key is matched
    /// and a value typed at query time.
    pub(super) fn plugin_receiver(&self, plugin_id: &str, receiver: plugin::CallReceiver) -> PluginReceiver {
        use crate::model::conventions::{Invocant, InvocantMark};
        match receiver {
            plugin::CallReceiver::Class(class) => PluginReceiver {
                invocant: Invocant::assume_canonical(class.clone()),
                span: None,
                class: Some(class),
            },
            plugin::CallReceiver::At(at) => PluginReceiver {
                invocant: Invocant::expr(self.source_at(at)),
                span: Some(at),
                class: None,
            },
            plugin::CallReceiver::Bridged { token, match_mode } => PluginReceiver {
                invocant: Invocant::bridged(plugin_id, token, match_mode),
                span: None,
                class: None,
            },
            plugin::CallReceiver::Mark { at, key, match_mode } => PluginReceiver {
                invocant: Invocant::Marked(Box::new(InvocantMark {
                    plugin: plugin_id.to_string(),
                    value: at,
                    key,
                    match_mode,
                })),
                span: None,
                class: None,
            },
        }
    }

    /// The source text of `span`; empty where the span is not in the file.
    fn source_at(&self, span: Span) -> String {
        use crate::build::cursor_sentinel::point_to_byte;
        std::str::from_utf8(self.source)
            .ok()
            .and_then(|src| src.get(point_to_byte(src, span.start)..point_to_byte(src, span.end)))
            .unwrap_or_default()
            .to_string()
    }

    /// Record `PluginLoadFact`s for a method-form load verb
    /// (`$app->plugin(...)`), TRIGGER-INDEPENDENTLY — the nested-plugin
    /// cascade runs inside `Mojolicious::Plugin` files that no Mojo
    /// trigger matches, so gating on the file class loses every load
    /// past the entrypoint (the receiver-gated dispatch lesson,
    /// `docs/adr/receiver-gated-dispatch.md`).
    ///
    /// Multi-value by construction: `ctx.args[i].string_values` carries
    /// the full constant-fold — a `qw(...)` loop topic, a `$_` postfix
    /// fold, OR a folded scalar constant — so `$app->plugin($_) for
    /// qw/A B C/` records A, B, AND C, and `$app->plugin(SOME_CONST)`
    /// records the folded name. The receiver rides on the fact and is
    /// settled where the load is read; config_span (arg i+1) rides through
    /// for loader-config `$conf` typing.
    pub(super) fn record_plugin_loads(
        &mut self,
        method: &str,
        node: Node<'a>,
        invocant_node: Option<Node<'a>>,
    ) {
        let Some(verbs) = self.load_manifest.get(method).cloned() else { return };
        for verb in verbs {
            self.record_loads_of(&verb, node, invocant_node);
        }
    }

    fn record_loads_of(&mut self, verb: &plugin::LoadVerb, node: Node<'a>, invocant_node: Option<Node<'a>>) {
        let Some((class, _)) = verb.slot.method() else { return };
        let args_flat = self.flat_call_args(self.extract_call_args(node));
        let named: Vec<(usize, Vec<String>)> = super::extract::args_at(&args_flat, verb.slot.place)
            .map(|(at, arg)| (at, self.arg_info_for(arg).string_values))
            .filter(|(_, names)| !names.is_empty())
            .collect();
        if named.is_empty() {
            return;
        }
        // The load holds on its receiver: read at query time, with the
        // reader's index (`FileAnalysis::settled_loads`).
        let receiver = invocant_node.map(|n| {
            self.emit_expr_witness(n);
            crate::model::file_analysis::ReceiverIsa { at: node_to_span(n), class: class.to_string() }
        });
        for (at, names) in named {
            // Emit the config value's Expr witness so a cross-file
            // `expr_type_at_span(config_span)` (the loader-config `$conf`
            // join in `FileAnalysis::settled_loads`) resolves the value's shape.
            let config_span = args_flat.get(at + 1).map(|&cfg| {
                self.emit_expr_witness(cfg);
                node_to_span(cfg)
            });
            for n in names.into_iter().filter(|n| !n.is_empty()) {
                self.plugin_loads.push(crate::model::file_analysis::PluginLoadFact::new(
                    n,
                    config_span,
                    verb.namespace.as_deref(),
                    receiver.clone(),
                ));
            }
        }
    }

    /// Local-only isa: does `child` reach `ancestor` through this
    /// file's `package_parents`? THE isa seam's build-time face:
    /// `class_isa` over the builder's still-accumulating parent map (a
    /// `LocalParents` impl), no index at build. Same walker, same
    /// budget as every other isa question — this was the one isa walk
    /// with no bound at all (seen-set only), and "no cycle" is a weaker
    /// guarantee than "terminates in bounded time".
    pub(super) fn package_isa_local(&self, child: &str, ancestor: &str) -> bool {
        crate::model::file_analysis::class_isa(child, ancestor, &self.package_parents, None)
    }

    /// Record a plugin's marks on the expression spanning `at`: every reader
    /// of an expression's value (a chained call's receiver, an assignment's
    /// edge) enters at its `Expr`, whatever kind of expression it is.
    pub(super) fn push_brand_overlay(
        &mut self,
        plugin_id: String,
        at: Span,
        on_class: String,
        set: Vec<(String, String)>,
        drop: Vec<String>,
    ) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        self.push_witness(Witness {
            attachment: WitnessAttachment::Expr(at),
            source: WitnessSource::Plugin(plugin_id.clone()),
            payload: WitnessPayload::BrandOverlay { ns: plugin_id, on_class, set, drop },
            span: at,
        });
    }

    /// Each topic-DSL verb call inherits the marks of the route base in
    /// force at it: the last base set before it in document order, a base
    /// set inside a `group { … }` restored when the group closes. Recorded
    /// as a `MarksFrom` edge, so the marks themselves are read at query
    /// time, wherever they come from.
    pub(super) fn link_topic_route_bases(&mut self) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        if self.route_bases.is_empty() {
            return;
        }
        // At a shared start a verb call reads the base before the base its
        // own `->to` sets (`under('/x')->to('a#')` is under the old base).
        let mut events: Vec<(Span, Option<usize>)> = self.topic_verb_calls.iter().map(|c| (*c, None)).collect();
        events.extend(self.route_bases.iter().enumerate().map(|(i, b)| (b.at, Some(i))));
        events.sort_by_key(|(at, base)| (at.start.row, at.start.column, base.is_some()));
        let mut groups = self.topic_group_spans.clone();
        groups.sort_by_key(|g| (g.start.row, g.start.column));
        let mut gi = 0usize;
        let mut frames: Vec<(Span, Option<usize>)> = Vec::new();
        let mut current: Option<usize> = None;
        let mut edges = Vec::new();
        for (at, base) in events {
            let point = at.start;
            while let Some((g, _)) = frames.last() {
                if (point.row, point.column) > (g.end.row, g.end.column) {
                    current = frames.pop().expect("checked non-empty").1;
                } else {
                    break;
                }
            }
            while gi < groups.len() && (groups[gi].start.row, groups[gi].start.column) <= (point.row, point.column) {
                if crate::model::file_analysis::contains_point(&groups[gi], point) {
                    frames.push((groups[gi], current));
                }
                gi += 1;
            }
            match base {
                Some(i) => current = Some(i),
                None => {
                    if let Some(b) = current.map(|i| &self.route_bases[i]) {
                        edges.push(Witness {
                            attachment: WitnessAttachment::Expr(at),
                            source: WitnessSource::Plugin(b.plugin.clone()),
                            payload: WitnessPayload::MarksFrom {
                                ns: b.plugin.clone(),
                                on_class: b.on_class.clone(),
                                from: WitnessAttachment::Expr(b.at),
                            },
                            span: at,
                        });
                    }
                }
            }
        }
        for w in edges {
            self.push_witness(w);
        }
    }

    /// Convert a plugin-produced `EmitAction` into real builder state. All
    /// emitted symbols carry a `Namespace::Framework { id }` tag so downstream
    /// queries can distinguish plugin-synthesized entities from native ones.
    pub(super) fn apply_emit_action(&mut self, plugin_id: String, action: plugin::EmitAction) {
        let ns = Namespace::framework(plugin_id.clone());
        match action {
            plugin::EmitAction::SetRouteBase { at, on_class } => {
                self.route_bases.push(super::RouteBase { at, plugin: plugin_id, on_class });
            }
            plugin::EmitAction::Brand { at, on_class, set, drop } => {
                self.push_brand_overlay(plugin_id, at, on_class, set, drop);
            }
            plugin::EmitAction::Diagnostic {
                message,
                span,
                severity,
                code,
            } => {
                self.plugin_diagnostics
                    .push(crate::model::file_analysis::PluginDiagnostic {
                        message,
                        span,
                        severity,
                        code,
                        plugin_id: plugin_id.clone(),
                    });
            }
            plugin::EmitAction::Method {
                name,
                span,
                selection_span,
                params,
                is_method,
                return_type,
                doc,
                on_class,
                display,
                hide_in_outline,
                opaque_return,
                outline_label,
                verb,
                attr,
                return_via_edge,
                return_via_call,
                callable,
            } => {
                let return_type_for_bag = return_type.clone();
                let detail = SymbolDetail::Sub {
                    params: params.into_iter().map(Into::into).collect(),
                    is_method,
                    doc,
                    opaque_return,
                    is_constant: false,
                    lexical: false,
                    returns_own_keys: false,
                };
                let target_pkg = on_class.clone().or_else(|| self.current_package.clone());
                // Projection-group enrollment: the plugin declared which
                // attr this accessor projects. Recorded on the analysis so
                // the group machinery (references/rename union) can find
                // name-mapped members (`has_size` for attr `size`).
                if let (Some(attr_name), Some(cls)) = (attr.clone(), target_pkg.clone()) {
                    self.attr_projections.push(
                        crate::model::file_analysis::AttrProjection::accessor(
                            cls,
                            attr_name,
                            name.clone(),
                        ),
                    );
                }

                let already_emitted = self.symbols.iter().any(|s| {
                    s.name == name
                        && s.kind == SymKind::Method
                        && s.package == target_pkg
                        && s.namespace == ns
                });
                if already_emitted { return; }

                let sid = if let Some(pkg) = on_class {
                    let saved = self.current_package.take();
                    self.current_package = Some(pkg);
                    let id = self.add_symbol_ns(name, SymKind::Method, span, selection_span, detail, ns);
                    self.current_package = saved;
                    id
                } else {
                    self.add_symbol_ns(name, SymKind::Method, span, selection_span, detail, ns)
                };
                let input = HashKeyOwner::named_input(target_pkg.clone(), self.symbols[sid.0 as usize].name.clone());
                self.register_callable(callable.as_ref(), input);
                // The ctor/column key the same plugin token minted first,
                // if any — the pair is a fact of the token, recorded here.
                let twin = self.symbols.iter().find(|s| {
                    matches!(s.kind, SymKind::HashKeyDef)
                        && s.name == self.symbols[sid.0 as usize].name
                        && s.selection_span == selection_span
                        && s.package == target_pkg
                }).map(|s| s.id);
                if let Some(k) = twin {
                    self.pair_co_declared(k, sid);
                }
                // Stamped post-mint; kept out of `add_symbol_ns` so the
                // core constructor stays narrow (defaults for the
                // builder-native paths, plugin policy only here).
                *self.presentation_mut(sid) = crate::model::file_analysis::Presentation {
                    hide_in_outline,
                    doc: None,
                    deprecation: None,
                    display,
                    listing: crate::model::file_analysis::Presentation::listing(outline_label, verb),
                };
                // Mirror the return type into the bag so walk-time and
                // post-walk consumers see the plugin-synthesized sub
                // through the same bag-query path locals + imports
                // already use. Symbol(sid) is pushed unconditionally —
                // class-scoped and free-fn synth both publish here.
                // Writeback's `Member{owner, name}` mirror reads
                // back through the registry's Edge(Symbol(sid)) chase,
                // so the per-class slot is populated for class-scoped
                // synth too. Bridges remain the dispatch mechanism for
                // plugin namespaces (CLAUDE.md rule #8).
                if let Some(rt) = return_type_for_bag {
                    use crate::model::witnesses::{
                        Witness, WitnessAttachment, WitnessPayload, WitnessSource,
                    };
                    self.push_witness(Witness {
                        attachment: WitnessAttachment::Symbol(sid),
                        source: WitnessSource::Plugin(plugin_id.clone()),
                        payload: WitnessPayload::InferredType(rt),
                        span,
                    });
                } else if let Some(target) = return_via_edge {
                    // Lazy return type: emit `Symbol(sid) →
                    // Edge(target)`. `target` is whichever
                    // attachment the source callable carries
                    // (`Expr(span)` for anon-sub bodies, or
                    // `Member{owner, name}` for `\&foo` /
                    // `\&Foo::bar` references — the bag's existing
                    // edge-chase covers both, including the
                    // cross-file `module_index` recursion for
                    // Member). Writeback projects this
                    // single Symbol-attached emission to
                    // `Member{owner, name}` for class-
                    // scoped methods at the post-walk pass.
                    use crate::model::witnesses::{
                        Witness, WitnessAttachment, WitnessPayload, WitnessSource,
                    };
                    self.push_witness(Witness {
                        attachment: WitnessAttachment::Symbol(sid),
                        source: WitnessSource::Plugin(plugin_id),
                        payload: WitnessPayload::Edge(target),
                        span,
                    });
                } else if let Some(value) = return_via_call {
                    // The value is read at query time: whatever callable it
                    // holds there, the method returns what calling it does.
                    use crate::model::witnesses::{Callee, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
                    self.push_witness(Witness {
                        attachment: WitnessAttachment::Symbol(sid),
                        source: WitnessSource::Plugin(plugin_id),
                        payload: WitnessPayload::Invoke { callee: Callee::Value(value), receiver: None, args: None, demand: None },
                        span,
                    });
                }
            }
            plugin::EmitAction::HashKeyDef { name, owner, span, selection_span } => {
                let detail = SymbolDetail::HashKeyDef { owner, is_dynamic: false };
                let pkg = self.current_package.clone();
                let key_id =
                    self.add_symbol_ns(name.clone(), SymKind::HashKeyDef, span, selection_span, detail, ns);
                // The accessor the same plugin token minted (DBIC `add_columns`,
                // Class::Accessor): one declaration, two symbols.
                let twin = self.symbols.iter().find(|s| {
                    matches!(s.kind, SymKind::Method)
                        && s.name == name
                        && s.selection_span == selection_span
                        && s.package == pkg
                }).map(|s| s.id);
                if let Some(m) = twin {
                    self.pair_co_declared(m, key_id);
                }
            }
            plugin::EmitAction::HashKeyAccess { name, owner, span, access } => {
                // Owner-carrying binding so the linkage pass (which looks
                // for HashKeyAccess → HashKeyDef by name+owner) pairs these
                // refs to both in-file and cross-file defs automatically.
                self.refs.push(Ref {
                    kind: RefKind::HashKeyAccess { var_text: String::new(), dies_on_undef: false, literal: false },
                    span,
                    scope: self.current_scope(),
                    target_name: name,
                    access,
                    binding: Some(crate::model::file_analysis::RefBinding::HashKey {
                        owner,
                        sym: None,
                    }),
                    folded_from: None,
                    arg_count: None,
                    evaluated_before: self.evaluated_before_span(span),
                });
            }
            plugin::EmitAction::Handler {
                name, owner, dispatchers, params, span, selection_span, display,
                hide_in_outline, outline_label, verb, callable, qualifier,
            } => {
                // Dedup: the partial-route re-dispatch re-runs `->to`
                // plugins post-fold, so the same Handler (same name +
                // span) can be produced twice. Keep one.
                let already = self.symbols.iter().any(|s| {
                    s.name == name
                        && s.kind == SymKind::Handler
                        && s.span == span
                        && s.namespace == ns
                });
                if already {
                    return;
                }
                self.register_callable(callable.as_ref(), HashKeyOwner::Handler { owner: Box::new(owner.clone()), name: name.as_str().into(), slot: Default::default() });
                let runs = self.named_callable_input(callable.as_ref());
                let detail = SymbolDetail::Handler {
                    owner,
                    dispatchers: dispatchers.into(),
                    params: params.into_iter().map(Into::into).collect(),
                    runs: runs.map(Box::new),
                    qualifier: qualifier.map(|q| Box::new(q.of(&plugin_id))),
                };
                let sid = self.add_symbol_ns(name, SymKind::Handler, span, selection_span, detail, ns);
                *self.presentation_mut(sid) = crate::model::file_analysis::Presentation {
                    hide_in_outline,
                    doc: None,
                    deprecation: None,
                    display: Some(display),
                    listing: crate::model::file_analysis::Presentation::listing(outline_label, verb),
                };
            }
            plugin::EmitAction::PluginLoad { name, config_span, namespace } => {
                self.plugin_loads.push(crate::model::file_analysis::PluginLoadFact::new(name, config_span, namespace.as_deref(), None));
            }
            plugin::EmitAction::MethodCallRef { method_name, receiver, span } => {
                // Standard MethodCall ref — gd/gr/hover/rename route to
                // the usual resolution path (inheritance walk + module
                // index + type inference). The plugin's job is just
                // "there's a call to method X on receiver Y here".
                if !self.method_call_ref_dedup.insert((
                    span.start,
                    span.end,
                    method_name.clone(),
                )) {
                    return;
                }
                let receiver = self.plugin_receiver(&plugin_id, receiver);
                let ref_idx = self.refs.len();
                self.refs.push(Ref {
                    kind: RefKind::MethodCall {
                        invocant: receiver.invocant,
                        invocant_span: receiver.span,
                        method_name_span: span,
                        member_op: None,
                        named_by_string: false,
                        constructs: false,
                    },
                    span,
                    scope: self.current_scope(),
                    target_name: method_name,
                    access: AccessKind::Read,
                    binding: None,
                    folded_from: None,
                    arg_count: None,
                    evaluated_before: self.evaluated_before_span(span),
                });
                if let Some(c) = receiver.class {
                    self.method_call_invocant.insert(ref_idx, c);
                }
            }
            // The arguments a dispatch call passes its handler are read
            // where the match's captures are in hand (`dispatch_pattern_plugins`).
            plugin::EmitAction::DispatchCall { name, dispatcher, owner, span, args, qualifier } => {
                // Same pattern as HashKeyAccess: record the owner so
                // `build_indices` can link the ref to its Handler def in
                // O(1) and `resolve::refs_to` matches cross-file by
                // (owner, name).
                if self.dispatch_dedup.insert((
                    span.start,
                    span.end,
                    dispatcher.clone(),
                    name.clone(),
                )) {
                    self.refs.push(Ref {
                        kind: RefKind::DispatchCall { dispatcher, args: args.map(plugin::HandlerArgs::region), qualifier: qualifier.map(Into::into) },
                        span,
                        scope: self.current_scope(),
                        target_name: name,
                        access: AccessKind::Read,
                        binding: Some(crate::model::file_analysis::RefBinding::Handler {
                            owner,
                            sym: None,
                        }),
                        folded_from: None,
                        arg_count: None,
                        evaluated_before: self.evaluated_before_span(span),
                    });
                }
            }
            plugin::EmitAction::Symbol {
                name, kind, span, selection_span, detail, return_type,
                display, hide_in_outline, verb,
            } => {
                // The per-symbol return type rides at the action
                // level, not on `SymbolDetail`. The Symbol(sid) push
                // is the canonical record — chain typing's bag-routed
                // queries see plugin-synthesized callables uniformly
                // with locals + imports. Writeback iterates symbols
                // and pushes `Member{owner, name} → Edge(Symbol(sid))`
                // for the primary slot when the sym carries a class.
                let sid = self.add_symbol_ns(name, kind, span, selection_span, detail, ns);
                *self.presentation_mut(sid) = crate::model::file_analysis::Presentation {
                    hide_in_outline,
                    doc: None,
                    deprecation: None,
                    display,
                    listing: crate::model::file_analysis::Presentation::listing(None, verb),
                };
                if let Some(rt) = return_type {
                    use crate::model::witnesses::{
                        Witness, WitnessAttachment, WitnessPayload, WitnessSource,
                    };
                    self.push_witness(Witness {
                        attachment: WitnessAttachment::Symbol(sid),
                        source: WitnessSource::Plugin(plugin_id),
                        payload: WitnessPayload::InferredType(rt),
                        span,
                    });
                }
            }
            plugin::EmitAction::ImportRef { name, package, span } => {
                // The plugin-facing equivalent of core's qw/`-as` import-token
                // refs: a BYO exporter plugin makes its custom rename-spec
                // tokens navigable by emitting a `FunctionCall` ref pinned to a
                // package — the exporting module for a remote name (joins the
                // source sub's rename), or the consuming package for a local
                // alias (a self-contained local group).
                self.add_bound_ref(
                    RefKind::FunctionCall,
                    span,
                    name,
                    AccessKind::Read,
                    package.map(|package| {
                        crate::model::file_analysis::RefBinding::Function { package }
                    }),
                );
            }
            plugin::EmitAction::PackageParent { package, parent } => {
                self.package_parents.push(package, parent);
            }
            plugin::EmitAction::Import { module_name, mut imported_symbols, span } => {
                // Plugin-synthetic `use` — indistinguishable from a
                // hand-written `use Module qw(name1 name2)` downstream.
                // The whole imported-function machinery (hover, gd,
                // sig-help, unresolved-function diagnostic, completion
                // detail) just works. `qw_close_paren` stays None —
                // there's no qw list to insert into for auto-import.
                // Where a keyword's names begin is `input_keys()`'s to say.
                for s in imported_symbols.iter_mut().filter(|s| s.keyword) {
                    s.names_at = self.keyword_names_at(&module_name, &s.local_name);
                }
                let package = self.import_scope_at(span.start).package().to_string();
                self.imports.push(Import::new(module_name, imported_symbols, span, package));
            }
            plugin::EmitAction::PackageVariable { name, span } => {
                self.declare_package_variable(name, span);
            }
            plugin::EmitAction::RequireDeclaration { required, span } => {
                self.switch_hint(span, crate::model::file_analysis::LexicalHint::RequireDeclaration, required);
            }
            plugin::EmitAction::Hint { hint, on, span } => {
                self.switch_hint(span, hint, on);
            }
            plugin::EmitAction::VarHolds { variable, at, value } => {
                self.deferred_var_holds.push(DeferredVarHolds { variable, at, value, plugin_id: plugin_id.clone() });
            }
            plugin::EmitAction::SyntheticUse { module, args, imports, span } => {
                // Route through the same worker `visit_use` uses. Plugin
                // dispatch re-fires inside; `use_dedup` breaks cycles.
                // `node: None` skips source-positioned ref emission
                // (parent PackageRefs, qw-import FunctionCalls) — there's
                // no source span to attach those to. The Module symbol,
                // framework mode flip, package_uses, package_parents, the
                // `Import` entry, and the recursive `on_use` dispatch all
                // run identically to a literal `use`. `plugin_id` rides
                // through as `synthesized_by` so the Module symbol carries
                // the emitting plugin's `Namespace::Framework { id }` tag
                // — `--dump-package` / outline filters can distinguish
                // synthesized Module symbols from user-written ones.
                // Anything DOWNSTREAM of the synthetic (re-entered
                // `on_use` hooks, has-synthesizers, etc.) gets its own
                // emitter's id through the regular `apply_emit_action`
                // path; the namespace chain works out naturally.
                self.process_use(module, args, imports, Vec::new(), false, span, span, None, Some(plugin_id));
            }
            plugin::EmitAction::PluginNamespace {
                id,
                kind,
                bridges,
                entity_names,
                decl_span,
            } => {
                // Find-or-create the namespace. Bridges union across
                // repeated emissions so dotted helpers emitted one at
                // a time aggregate into a single namespace; entity_names
                // is resolved now against symbols already emitted by
                // this plugin in THIS dispatch (and any earlier one).
                let plugin_id_for_ns = plugin_id.clone();
                // O(symbols) with O(1) name lookup — the previous
                // `entity_names.iter().any(...)` inside the filter was
                // O(symbols × entity_names). Helpers register dozens
                // of names per app; the quadratic scan compounds.
                let entity_name_set: std::collections::HashSet<&str> =
                    entity_names.iter().map(|s| s.as_str()).collect();
                let entities: Vec<_> = self.symbols.iter()
                    .filter(|s| matches!(
                        &s.namespace,
                        crate::model::file_analysis::Namespace::Framework { id } if id == &plugin_id_for_ns
                    ))
                    .filter(|s| entity_name_set.contains(s.name.as_str()))
                    .map(|s| s.id)
                    .collect();

                // Namespace identity is (plugin_id, id) — not just `id`.
                // Two plugins that both pick "app" as an id belong to
                // different namespaces; matching only on `id` would
                // silently merge entities and bridges across plugins.
                let existing = self.plugin_namespaces.iter_mut()
                    .find(|n| n.id == id && n.plugin_id == plugin_id_for_ns);
                if let Some(existing) = existing {
                    for b in bridges {
                        if !existing.bridges.contains(&b) {
                            existing.bridges.push(b);
                        }
                    }
                    for e in entities {
                        if !existing.entities.contains(&e) {
                            existing.entities.push(e);
                        }
                    }
                } else {
                    self.plugin_namespaces.push(crate::model::file_analysis::PluginNamespace {
                        id,
                        plugin_id: plugin_id_for_ns,
                        kind,
                        entities,
                        bridges,
                        decl_span,
                    });
                }
            }
        }
    }

    /// The string an argument passes where the build can name it, with the
    /// span of a literal's content: a literal, a fat-comma key, or a
    /// bareword or variable the constant table folds.
    pub(super) fn arg_string_value(&self, arg: Node<'a>) -> (Option<String>, Option<Span>) {
        let text = arg.utf8_text(self.source).unwrap_or("");
        match arg.kind_of() {
            Kind::StringLiteral | Kind::InterpolatedStringLiteral => {
                // An empty literal has no content: its value is "" and it
                // has no span.
                let value = crate::cst::string_value(arg, self.source);
                let content_span = value.as_ref().map(|(_, span)| *span);
                (Some(value.map(|(text, _)| text).unwrap_or_default()), content_span)
            }
            // A fat-comma key's text IS the value, never const-folded (a
            // key that happens to match a constant name is still that key).
            Kind::AutoquotedBareword => (Some(text.to_string()), None),
            // A positional bareword may be a constant (`$app->plugin(EXTRA)`
            // where `use constant EXTRA => 'Gizmos'`), else its own token.
            Kind::Bareword => {
                let folded = self.resolve_constant_strings(text, arg).and_then(|f| f.into_iter().next());
                (folded.or_else(|| Some(text.to_string())), None)
            }
            Kind::Scalar | Kind::Array | Kind::Hash => {
                (self.resolve_constant_strings(text, arg).and_then(|f| f.into_iter().next()), None)
            }
            _ => (None, None),
        }
    }

    /// Build an `ArgInfo` for a plugin. Constant-folds literals, barewords,
    /// and `$var` references that accumulate in the constant table. When the
    /// arg is an anonymous sub, also extracts its param list so plugins
    /// registering handlers (`->on('ready', sub ($s, $m) {})`) can preserve
    /// the handler signature for later sig-help lookup.
    ///
    /// `&mut self` because it emits the arg's `Expr(span)` witness, which
    /// mints an anonymous sub's symbol and gives `return_via_call` a value
    /// to read.
    pub(super) fn arg_info_for(&mut self, arg: Node<'a>) -> plugin::ArgInfo {
        let text = arg.utf8_text(self.source).unwrap_or("").to_string();
        let (string_value, content_span) = self.arg_string_value(arg);
        // `string_values` is the multi-value channel: a loop registration
        // (`$app->helper("get_$name" => …) for my $name (qw(a b))`) folds to
        // every candidate. The general enumeration owns literal / interpolated
        // / constant-ref / concat folding; an undecidable arg yields empty and
        // falls back to the single `string_value` (a fat-comma bareword key,
        // an unfolded interpolation the plugin then skips).
        let mut string_values = self.enumerate_string_values(arg);
        if string_values.is_empty() {
            string_values.extend(string_value.clone());
        }
        self.emit_expr_witness(arg);
        // The callable this argument passes, as written: `sub {...}` or
        // `\&name` here, or the one a scalar holds by constant fold
        // (`my $h = sub {...}; get '/x' => $h`). Its anonymous sub's symbol
        // was minted when the sub was walked. Any other value is read at
        // query time (`return_via_call`), never typed here.
        let callable = self.passed_callable(arg);
        let sub_params = match callable {
            Some(c) if c.is(Kind::AnonymousSubroutineExpression) => self.extract_anonymous_sub_params(c),
            _ => Vec::new(),
        };
        let callable_return_edge = callable.and_then(|c| self.coderef_return_edge_for(c));
        // `\&name` refgen — the named sub a registration plugin may want to
        // type the first param of. Bare names stay bare so the deferred
        // resolver scopes them to the current package.
        let ref_sub_name = match callable {
            Some(c) if c.is(Kind::RefgenExpression) => self.extract_names_from_refgen(c).into_iter().next(),
            _ => None,
        };
        let value_shape = self.classify_value_shape(arg);
        plugin::ArgInfo {
            text,
            string_value,
            string_values,
            span: node_to_span(arg),
            content_span,
            value_shape,
            sub_params,
            callable_return_edge,
            ref_sub_name,
        }
    }

    /// Extract params from an anonymous sub. Delegates to the builder's
    /// shared named-sub extractor (signature syntax + `my (...) = @_` +
    /// `shift`/`$_[N]` unpacks, all via tree walking) so the two codepaths
    /// can't diverge.
    pub(super) fn extract_anonymous_sub_params(&self, sub_node: Node<'a>) -> Vec<plugin::EmittedParam> {
        self.extract_params(sub_node)
            .into_iter()
            .map(|p| plugin::EmittedParam {
                name: p.name,
                default: p.default,
                is_slurpy: false,
                pass: p.pass,
                is_invocant: false,
            })
            .collect()
    }
}

impl<'a> Builder<'a> {
    /// A plugin registered `callable` as a helper or handler whose input is
    /// `input`: an anonymous callable has no name of its own for a call to
    /// reach, so it answers to its registration's. A named sub keeps its
    /// own (`\&mail` is still called as `mail`).
    /// The owner a key of `owner` answers to once registrations are
    /// adopted: a registered anonymous callable's input is the one it was
    /// registered as. Gates that run before adoption compare through it.
    pub(super) fn as_registered(&self, owner: &HashKeyOwner) -> HashKeyOwner {
        match owner {
            HashKeyOwner::AnonInput { callable, slot } => self
                .registered_inputs
                .iter()
                .find(|(s, _)| s == callable)
                .map_or_else(|| owner.clone(), |(_, o)| o.clone().with_slot(*slot)),
            HashKeyOwner::Input { .. } => self
                .input_aliases
                .iter()
                .find(|(from, _)| from == owner)
                .map_or_else(|| owner.clone(), |(_, to)| to.clone()),
            _ => owner.clone(),
        }
    }

    /// The input index with its callables caught up with the symbol table.
    pub(super) fn input_index(&self) -> std::cell::Ref<'_, InputIndex> {
        {
            let mut ix = self.input_index.borrow_mut();
            let ix = &mut *ix;
            for s in &self.symbols[ix.callables_seen..] {
                if matches!(s.kind, SymKind::Sub | SymKind::Method) {
                    ix.callables.entry(s.name.to_string()).or_default().push(s.id);
                }
            }
            ix.callables_seen = self.symbols.len();
        }
        self.input_index.borrow()
    }

    /// The input index with its keys caught up too.
    pub(super) fn input_keys(&self) -> std::cell::Ref<'_, InputIndex> {
        let adoptions = (self.registered_inputs.len(), self.input_aliases.len());
        {
            let mut ix = self.input_index.borrow_mut();
            let ix = &mut *ix;
            if ix.adoptions != adoptions {
                ix.adoptions = adoptions;
                ix.keys.clear();
                ix.keys_seen = 0;
            }
            for s in &self.symbols[ix.keys_seen..] {
                if let SymbolDetail::HashKeyDef { owner, .. } = &s.detail {
                    ix.keys.entry(self.as_registered(owner)).or_default().insert(s.name.to_string());
                }
            }
            ix.keys_seen = self.symbols.len();
        }
        self.input_index()
    }

    /// The subs and methods this file declares as `name` in `package`, in
    /// symbol order.
    pub(super) fn callables_declared(&self, package: Option<&str>, name: &str) -> Vec<SymbolId> {
        let ix = self.input_index();
        ix.callables_named(name)
            .iter()
            .copied()
            .filter(|id| self.symbols[id.0 as usize].package.as_deref() == package)
            .collect()
    }

    /// The input of a NAMED callable a registration runs (`\&mail`, or a
    /// declared sub's symbol). An anonymous one is adopted instead.
    fn named_callable_input(&self, callable: Option<&crate::model::witnesses::WitnessAttachment>) -> Option<HashKeyOwner> {
        use crate::model::witnesses::WitnessAttachment;
        match callable? {
            WitnessAttachment::Member { owner, name, .. } => Some(HashKeyOwner::named_input(Some(owner.clone()), name.clone())),
            WitnessAttachment::Symbol(sid) => {
                let sym = self.symbols.get(sid.0 as usize)?;
                (!sym.flags.contains(crate::model::file_analysis::SymbolFlags::ANONYMOUS))
                    .then(|| HashKeyOwner::input_of(sym, &self.namespace_ranges))
            }
            _ => None,
        }
    }

    pub(super) fn register_callable(
        &mut self,
        callable: Option<&crate::model::witnesses::WitnessAttachment>,
        input: HashKeyOwner,
    ) {
        let Some(crate::model::witnesses::WitnessAttachment::Symbol(sid)) = callable else { return };
        let anonymous = self
            .symbols
            .get(sid.0 as usize)
            .is_some_and(|s| s.flags.contains(crate::model::file_analysis::SymbolFlags::ANONYMOUS));
        if anonymous && !self.registered_inputs.iter().any(|(s, _)| s == sid) {
            self.registered_inputs.push((*sid, input));
        }
    }

    /// Every key of a registered anonymous callable — its parameters' and
    /// the reads that declare them, and the calls through a value holding
    /// it — moves to the input it was registered as. One registration per
    /// callable: the first names it.
    pub(super) fn adopt_registered_inputs(&mut self) {
        if self.registered_inputs.is_empty() && self.input_aliases.is_empty() {
            return;
        }
        let adopted = |owner: &HashKeyOwner| -> Option<HashKeyOwner> {
            let to = self.as_registered(owner);
            (to != *owner).then_some(to)
        };
        let mut sym_moves = Vec::new();
        for s in &self.symbols {
            if let SymbolDetail::HashKeyDef { owner, .. } = &s.detail {
                if let Some(to) = adopted(owner) {
                    sym_moves.push((s.id, to));
                }
            }
        }
        let mut group_moves = Vec::new();
        for s in &self.symbols {
            if let SymbolDetail::Variable { keys_of: Some(roles), .. } = &s.detail {
                let crate::model::file_analysis::KeysOf { input, returned } = &**roles;
                let moved = crate::model::file_analysis::KeysOf {
                    input: input.as_ref().map(|o| adopted(o).unwrap_or_else(|| o.clone())),
                    returned: returned.as_ref().map(|o| adopted(o).unwrap_or_else(|| o.clone())),
                };
                if moved != **roles {
                    group_moves.push((s.id, moved));
                }
            }
        }
        let mut ref_moves = Vec::new();
        for (i, r) in self.refs.iter().enumerate() {
            if let Some(crate::model::file_analysis::RefBinding::HashKey { owner, .. }) = &r.binding {
                if let Some(to) = adopted(owner) {
                    ref_moves.push((i, to));
                }
            }
        }
        // The owners move under the index: it re-reads them.
        {
            let mut ix = self.input_index.borrow_mut();
            ix.keys.clear();
            ix.keys_seen = 0;
        }
        for (sid, to) in sym_moves {
            if let SymbolDetail::HashKeyDef { owner, .. } = &mut self.symbols[sid.0 as usize].detail {
                *owner = to;
            }
        }
        for (i, to) in ref_moves {
            if let Some(crate::model::file_analysis::RefBinding::HashKey { owner, .. }) = &mut self.refs[i].binding {
                *owner = to;
            }
        }
        for (sid, to) in group_moves {
            if let SymbolDetail::Variable { keys_of, .. } = &mut self.symbols[sid.0 as usize].detail {
                *keys_of = Some(Box::new(to));
            }
        }
    }
}
