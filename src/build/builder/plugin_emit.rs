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
        let named: Vec<(KnownText, Span)> = super::extract::args_at(&args_flat, verb.slot.place)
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
                    name: name.into(),
                    span,
                    dispatcher: method.to_string(),
                    owner: verb.owner.clone().into(),
                    receiver,
                    call_span,
                    qualifier: None,
                },
            ));
        }
    }

    /// A declaration names method `name` of `receiver` at `span`, for the
    /// framework to call. `by_string`: a class need not have it, since a child
    /// or whoever takes a role may write it.
    pub(super) fn push_method_named(&mut self, name: String, receiver: PluginReceiver, span: Span, by_string: bool) {
        let ref_idx = self.refs.len();
        self.refs.push(Ref {
            kind: RefKind::MethodCall {
                invocant: receiver.invocant,
                invocant_span: receiver.span,
                method_name_span: span,
                member_op: None,
                named_by_string: by_string,
                constructs: false,
            },
            span,
            scope: self.current_scope(),
            target_name: name,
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

    pub(super) fn receiver_at_node(node: String) -> PluginReceiver {
        PluginReceiver {
            invocant: crate::model::conventions::Invocant::assume_canonical(node.clone()),
            span: None,
            class: Some(node),
        }
    }

    /// A plugin `MethodCallRef`'s receiver as the model holds it. Only a
    /// class the plugin names is a class the build knows; a key is matched
    /// and a value typed at query time.
    pub(super) fn plugin_receiver(plugin_id: &str, receiver: plugin::CallReceiver) -> PluginReceiver {
        use crate::model::conventions::{Invocant, InvocantMark};
        match receiver {
            plugin::CallReceiver::Class(class) => Self::receiver_at_node(class),
            plugin::CallReceiver::Rail(rail) => Self::receiver_at_node(crate::model::file_analysis::rail_node(&rail)),
            plugin::CallReceiver::At(at) => PluginReceiver {
                invocant: Invocant::Expr,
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
    /// settled where the load is read; the config (arg i+1) rides through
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
        let named: Vec<(usize, Vec<KnownText>)> = super::extract::args_at(&args_flat, verb.slot.place)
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
        let config_to = verb.config_to.as_ref().and_then(|slot| slot.config().ok());
        for (at, names) in named {
            // Emit the config value's Expr witness so a cross-file
            // `expr_type_whole` (the loader-config `$conf`
            // join in `FileAnalysis::settled_loads`) resolves the value's shape.
            let config = config_to.as_ref().zip(args_flat.get(at + 1)).map(|(to, &cfg)| {
                self.emit_expr_witness(cfg);
                crate::model::file_analysis::LoadConfig { at: node_to_span(cfg), to: to.clone() }
            });
            for n in names.into_iter().filter(|n| !n.is_empty()) {
                self.plugin_loads.push(crate::model::file_analysis::PluginLoadFact::new(
                    n.into(),
                    config.clone(),
                    verb.namespace.as_deref(),
                    receiver.clone(),
                ));
            }
        }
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
                owner,
                display,
                hide_in_outline,
                opaque_return,
                outline_label,
                verb,
                attr,
                returns_value,
                callable,
            } => {
                let home = owner.map(|o| o.node().into_owned());
                let detail = SymbolDetail::Sub {
                    params: params.into_iter().map(Into::into).collect(),
                    is_method,
                    doc,
                    opaque_return,
                    is_constant: false,
                    lexical: false,
                    returns_own_keys: false,
                    installs: None,
                    prototype: None,
                };
                let target_pkg = home.clone().or_else(|| self.current_package.clone());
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

                // An opaque method is a link plugins name at each use of it
                // (a dotted helper's shared prefix), not a new declaration.
                let link = |s: &Symbol| matches!(s.detail, SymbolDetail::Sub { opaque_return: true, .. });
                let already_emitted = self.symbols.callables_in(&name, target_pkg.as_deref())
                    .any(|s| s.kind == SymKind::Method && s.namespace == ns && (s.span == span || (opaque_return && link(s))));
                if already_emitted { return; }

                let sid = if let Some(pkg) = home {
                    let saved = self.current_package.take();
                    self.current_package = Some(pkg);
                    let id = self.add_symbol_ns(name, SymKind::Method, span, selection_span, detail, ns);
                    self.current_package = saved;
                    id
                } else {
                    self.add_symbol_ns(name, SymKind::Method, span, selection_span, detail, ns)
                };
                let input = HashKeyOwner::named_input(target_pkg.clone(), self.symbols[sid.0 as usize].name.clone());
                let written = callable.and_then(|at| self.callable_at(at));
                self.register_callable(written.as_ref(), input);
                // The ctor/column key the same plugin token minted first,
                // if any — the pair is a fact of the token, recorded here.
                let twin = self.symbols.keys_in(&self.symbols[sid.0 as usize].name, target_pkg.as_deref()).find(|s| {
                    s.selection_span == selection_span
                }).map(|s| s.id);
                if let Some(k) = twin {
                    self.pair_co_declared(k, sid);
                }
                // Stamped post-mint; kept out of `add_symbol_ns` so the
                // core constructor stays narrow (defaults for the
                // builder-native paths, plugin policy only here).
                let presentation = crate::model::file_analysis::Presentation {
                    hide_in_outline,
                    doc: None,
                    deprecation: None,
                    display,
                    listing: crate::model::file_analysis::Presentation::listing(outline_label, verb),
                };
                self.symbols.edit(sid, |s| *s.presentation = presentation);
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
                use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
                let payload = if let Some(rt) = return_type {
                    Some(self.plugin_code.value(&rt, target_pkg.as_deref().filter(|_| is_method)).into())
                } else if let Some(at) = returns_value {
                    Some(WitnessPayload::Edge(WitnessAttachment::Expr(at)))
                } else {
                    if let Some(at) = callable {
                        self.runs_what_is_at(sid, at, plugin_id.clone());
                    }
                    None
                };
                if let Some(payload) = payload {
                    self.push_witness(Witness {
                        attachment: WitnessAttachment::Symbol(sid),
                        source: WitnessSource::Plugin(plugin_id),
                        payload,
                        span,
                    });
                }
            }
            plugin::EmitAction::WrapMethod { name, span, callable, around } => {
                self.wrap_method(plugin_id, name, span, callable, around);
            }
            plugin::EmitAction::HashKeyDef { name, owner, span, selection_span } => {
                let detail = SymbolDetail::HashKeyDef { owner, is_dynamic: false };
                let pkg = self.current_package.clone();
                let key_id =
                    self.add_symbol_ns(name.clone(), SymKind::HashKeyDef, span, selection_span, detail, ns);
                // The accessor the same plugin token minted (DBIC `add_columns`,
                // Class::Accessor): one declaration, two symbols.
                let twin = self.symbols.callables_in(&name, pkg.as_deref()).find(|s| {
                    matches!(s.kind, SymKind::Method) && s.selection_span == selection_span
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
                let already = self.symbols.named(&name).any(|s| {
                    s.kind == SymKind::Handler
                        && s.span == span
                        && s.namespace == ns
                });
                if already {
                    return;
                }
                let held = callable;
                let callable = callable.and_then(|at| self.callable_at(at));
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
                if let Some(at) = held {
                    self.runs_what_is_at(sid, at, plugin_id);
                }
                let presentation = crate::model::file_analysis::Presentation {
                    hide_in_outline,
                    doc: None,
                    deprecation: None,
                    display: Some(display),
                    listing: crate::model::file_analysis::Presentation::listing(outline_label, verb),
                };
                self.symbols.edit(sid, |s| *s.presentation = presentation);
            }
            plugin::EmitAction::PluginLoad { name, config, namespace } => {
                let config = config.and_then(|c| {
                    let to = c.to.config().ok().filter(|to| self.config_slots.get(&to.method).is_some_and(|s| s.contains(to)));
                    if to.is_none() {
                        log::error!("plugin `{plugin_id}`: no load_verbs() row has this `config_to`, so the config of `{name}` goes nowhere: {:?}", c.to);
                    }
                    Some(crate::model::file_analysis::LoadConfig { at: c.at, to: to? })
                });
                self.plugin_loads.push(crate::model::file_analysis::PluginLoadFact::new(name, config, namespace.as_deref(), None));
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
                let receiver = Self::plugin_receiver(&plugin_id, receiver);
                self.push_method_named(method_name, receiver, span, false);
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
                let presentation = crate::model::file_analysis::Presentation {
                    hide_in_outline,
                    doc: None,
                    deprecation: None,
                    display,
                    listing: crate::model::file_analysis::Presentation::listing(None, verb),
                };
                self.symbols.edit(sid, |s| *s.presentation = presentation);
                if let Some(rt) = return_type {
                    use crate::model::witnesses::{
                        Witness, WitnessAttachment, WitnessSource,
                    };
                    let payload = self.plugin_code.value(&rt, None).into();
                    self.push_witness(Witness {
                        attachment: WitnessAttachment::Symbol(sid),
                        source: WitnessSource::Plugin(plugin_id),
                        payload,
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
            plugin::EmitAction::MayLoad { path, span } => {
                let package = self.import_scope_at(span.start).package().to_string();
                self.may_loads.push(FileLoad { path: StringPattern::beside(&path), package: Some(package), span, runs: LoadRuns::Maybe });
            }
            plugin::EmitAction::UnplacedSub { name, span } => {
                let written_in = self.import_scope_at(span.start).package().to_string();
                let by = crate::model::file_analysis::NamedBy::Glob;
                self.computed_subs.push(crate::model::file_analysis::ComputedSub { name: StringPattern::text(name), package: None, written_in, by, span });
            }
            plugin::EmitAction::RequireDeclaration { required, span } => {
                self.switch_hint(span, crate::model::file_analysis::LexicalHint::RequireDeclaration, required);
            }
            plugin::EmitAction::Hint { hint, on, span } => {
                self.switch_hint(span, hint, on);
            }
            plugin::EmitAction::CleanImports { reach, names, span } => {
                let package = self.import_scope_at(span.start).package().to_string();
                self.imports.clean(crate::model::file_analysis::ImportClean { package, reach, names, span });
            }
            plugin::EmitAction::SyntheticUse { module, args, span } => {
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
                let words = args.iter().map(|w| plugin::ArgInfo::word(KnownText::stated(w.clone()), span)).collect();
                // `-base` is a flag of the list, never a name it imports.
                let imports = args.iter().filter(|a| !a.starts_with('-')).cloned().collect();
                self.process_use(module, args, imports, words, false, span, span, None, Some(plugin_id));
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
                let mut entities: Vec<_> = entity_names
                    .iter()
                    .flat_map(|name| self.symbols.named(name))
                    .filter(|s| matches!(
                        &s.namespace,
                        crate::model::file_analysis::Namespace::Framework { id } if id == &plugin_id_for_ns
                    ))
                    .map(|s| s.id)
                    .collect();
                entities.sort_unstable();
                entities.dedup();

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

    /// The texts an argument may pass, each known whole. A bareword no
    /// constant answers for is its own text.
    pub(super) fn arg_texts(&self, arg: Node<'a>) -> Vec<KnownText> {
        let mut texts = self.enumerate_string_values(arg);
        if texts.is_empty() {
            texts.extend(KnownText::word(arg, self.source));
        }
        texts
    }

    /// The text an argument passes, where it is one text whichever way the
    /// code runs.
    pub(super) fn arg_text(&self, arg: Node<'a>) -> Option<KnownText> {
        only(self.arg_texts(arg))
    }

    /// Build an `ArgInfo` for a plugin. Constant-folds literals, barewords,
    /// and `$var` references that accumulate in the constant table. When the
    /// arg is an anonymous sub, also extracts its param list so plugins
    /// registering handlers (`->on('ready', sub ($s, $m) {})`) can preserve
    /// the handler signature for later sig-help lookup.
    ///
    /// `&mut self` because it emits the arg's `Expr(span)` witness, which
    /// mints an anonymous sub's symbol and gives an emission's `callable` a
    /// value to read.
    pub(super) fn arg_info_for(&mut self, arg: Node<'a>) -> plugin::ArgInfo {
        let text = arg.utf8_text(self.source).unwrap_or("").to_string();
        let string_values = self.arg_texts(arg);
        let content_span = crate::cst::written_content_span(arg);
        self.emit_expr_witness(arg);
        // The callable this argument passes, as written: `sub {...}` or
        // `\&name` here, or the one a scalar holds by constant fold
        // (`my $h = sub {...}; get '/x' => $h`). Its anonymous sub's symbol
        // was minted when the sub was walked. Any other value is read at
        // query time, never typed here.
        let callable = self.passed_callable(arg);
        let sub_params = match callable {
            Some(c) if crate::cst::is_anonymous_callable(c) => self.extract_anonymous_sub_params(c),
            _ => Vec::new(),
        };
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
            string_value: only(string_values.clone()),
            string_values,
            span: node_to_span(arg),
            content_span,
            value_shape,
            sub_params,
            is_callable: callable.is_some(),
            ref_sub_name,
        }
    }

    /// The callable at `callable` wraps method `name` of the current package.
    /// One that runs in the method's place is a callable of the package under
    /// a name no call spells (`conventions::wrapper_name`), so whoever looks
    /// the method up finds it as it finds a sub of any file.
    fn wrap_method(&mut self, plugin_id: String, name: String, span: Span, callable: Span, around: bool) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let Some(package) = self.current_package.clone() else { return };
        self.modified_methods.insert((package.clone(), name.clone()));
        let of = around.then(|| {
            let nth = self.wrappers.entry((package.clone(), name.clone())).or_default();
            *nth += 1;
            (name.clone(), *nth)
        });
        self.wrapping_bodies.push(super::WrappingBody { callable, package: package.clone(), around: of.clone() });
        let runs = crate::model::witnesses::RunsWith { value: WitnessAttachment::Expr(callable), package, method: name.clone(), ahead: u32::from(around) };
        self.push_witness(Witness {
            attachment: WitnessAttachment::CallableArgs { callable: None },
            source: WitnessSource::Plugin(plugin_id.clone()),
            payload: WitnessPayload::RunsWith(Box::new(runs)),
            span: callable,
        });
        let Some((_, nth)) = of else { return };
        let detail = SymbolDetail::Sub {
            params: Vec::new(),
            is_method: false,
            doc: None,
            opaque_return: false,
            is_constant: false,
            lexical: false,
            returns_own_keys: false,
            installs: None,
            prototype: None,
        };
        let sid = self.add_symbol_ns(
            crate::model::conventions::wrapper_name(&name, nth),
            SymKind::Method,
            span,
            span,
            detail,
            Namespace::framework(plugin_id.clone()),
        );
        self.symbols.edit(sid, |s| {
            s.presentation.hide_in_outline = true;
            *s.flags |= crate::model::file_analysis::SymbolFlags::ANONYMOUS;
        });
        self.runs_what_is_at(sid, callable, plugin_id);
    }

    /// The value is read at query time: whatever callable `at` holds there,
    /// a call of `sid` runs it and returns what it does.
    fn runs_what_is_at(&mut self, sid: SymbolId, at: Span, plugin_id: String) {
        use crate::model::witnesses::{Callee, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let span = self.symbols[sid.0 as usize].span;
        self.push_witness(Witness {
            attachment: WitnessAttachment::Symbol(sid),
            source: WitnessSource::Plugin(plugin_id),
            payload: WitnessPayload::Invoke { callee: Callee::Runs(WitnessAttachment::Expr(at)), receiver: None, args: None, demand: None },
            span,
        });
    }

    /// The expression written at `at`, a span a plugin was handed.
    pub(super) fn value_at(&self, at: Span) -> Option<Node<'a>> {
        let node = self.syntax.covering(at.start, at.end)?;
        // A token's parent is always a named node.
        let named = if node.ts().is_named() { node } else { node.parent_raw()? };
        (node_to_span(named.ts()) == at).then(|| named.ts())
    }

    /// The callable the value at `at` is, as written.
    pub(super) fn callable_at(&self, at: Span) -> Option<crate::model::witnesses::WitnessAttachment> {
        self.coderef_return_edge_for(self.passed_callable(self.value_at(at)?)?)
    }

    /// Extract params from an anonymous sub. Delegates to the builder's
    /// shared named-sub extractor (signature syntax + `my (...) = @_` +
    /// `shift`/`$_[N]` unpacks, all via tree walking) so the two codepaths
    /// can't diverge.
    pub(super) fn extract_anonymous_sub_params(&self, sub_node: Node<'a>) -> Vec<plugin::EmittedParam> {
        self.extract_params(sub_node)
            .into_iter()
            .map(|p| plugin::EmittedParam {
                is_invocant: p.is_invocant(),
                name: p.name,
                default: p.default,
                is_slurpy: false,
                pass: p.pass,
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

    /// The input index, caught up with the symbol table.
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
            for s in self.symbols.since(ix.keys_seen) {
                if let SymbolDetail::HashKeyDef { owner, .. } = &s.detail {
                    ix.keys.entry(self.as_registered(owner)).or_default().insert(s.name.to_string());
                }
            }
            ix.keys_seen = self.symbols.len();
        }
        self.input_index.borrow()
    }

    /// The subs and methods this file declares as `name` in `package`, in
    /// symbol order.
    pub(super) fn callables_declared(&self, package: Option<&str>, name: &str) -> Vec<SymbolId> {
        self.symbols.callables_in(name, package).map(|s| s.id).collect()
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
        for s in self.symbols.every() {
            if let SymbolDetail::HashKeyDef { owner, .. } = &s.detail {
                if let Some(to) = adopted(owner) {
                    sym_moves.push((s.id, to));
                }
            }
        }
        let mut group_moves = Vec::new();
        for s in self.symbols.every() {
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
        for (i, r) in self.refs.every().enumerate() {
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
            self.symbols.edit(sid, |s| {
                if let SymbolDetail::HashKeyDef { owner, .. } = s.detail {
                *owner = to;
                }
            });
        }
        for (i, to) in ref_moves {
            if let Some(crate::model::file_analysis::RefBinding::HashKey { owner, .. }) = &mut self.refs[i].binding {
                *owner = to;
            }
        }
        for (sid, to) in group_moves {
            self.symbols.edit(sid, |s| {
                if let SymbolDetail::Variable { keys_of, .. } = s.detail {
                *keys_of = Some(Box::new(to));
                }
            });
        }
    }
}

/// The one text of `texts`, where there is one.
fn only(texts: Vec<KnownText>) -> Option<KnownText> {
    <[KnownText; 1]>::try_from(texts).ok().map(|[text]| text)
}
