//! Hover rendering: every markdown hover surface — cursor hover,
//! member hover, handler hover, and the symbol-hover primitives —
//! over the resolution and type queries.

use super::*;

/// A type or name as Markdown prose. Outside a code span a client reads
/// `Row<Product>` as text and an HTML tag, and drops the tag. Entities, not
/// backslashes: a client that shows Markdown source with concealment
/// (nvim) folds `&lt;` back to `<` but leaves a backslash on screen.
pub(crate) fn markdown_prose(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains(['<', '&']) {
        return text.into();
    }
    text.replace('&', "&amp;").replace('<', "&lt;").into()
}

/// What a callable's hover says under its declaration, in the order every
/// language shows it: where it lives (`*class Foo*`), what it returns and
/// how that relates to the receiver, its documentation.
/// Hover's line for a type's formal spelling (`render_type_formal`), or
/// nothing.
pub(crate) fn formal_line(formal: Option<&str>) -> String {
    formal.map(|f| format!("\n\n*recursive: {}*", markdown_prose(f))).unwrap_or_default()
}

/// A language's words for a rendering (`TypeWords`), from its conventions.
struct LanguageWords(&'static crate::model::conventions::LanguageConventions);

impl super::completion::TypeWords for LanguageWords {
    fn tag(&self, tag: &str) -> Option<String> {
        self.0.type_label(tag).map(str::to_string)
    }

    fn back_reference(&self, name: &super::RecName) -> Option<String> {
        Some(self.0.back_reference(name))
    }

    fn carrier(&self, kind: crate::model::conventions::CarrierKind) -> Option<crate::model::conventions::CarrierSpelling> {
        self.0.carrier_spelling(kind)
    }
}

/// A language's words with every back-reference formal: the spelling
/// hover sets beside a label that names its recursions.
struct FormalWords(&'static crate::model::conventions::LanguageConventions);

impl super::completion::TypeWords for FormalWords {
    fn tag(&self, tag: &str) -> Option<String> {
        self.0.type_label(tag).map(str::to_string)
    }

    fn carrier(&self, kind: crate::model::conventions::CarrierKind) -> Option<crate::model::conventions::CarrierSpelling> {
        self.0.carrier_spelling(kind)
    }
}

pub(crate) fn callable_hover_tail(
    owner: Option<(&str, &str)>,
    returns: Option<&str>,
    formal: Option<&str>,
    relation: Option<&ReturnRelation>,
    doc: Option<&str>,
) -> String {
    let mut out = String::new();
    if let Some((word, name)) = owner {
        out.push_str(&format!("\n\n*{} {}*", word, markdown_prose(name)));
    }
    if let Some(rt) = returns {
        let relation = match relation {
            Some(ReturnRelation::Receiver(name)) => format!(", its receiver `{name}`"),
            Some(ReturnRelation::ReceiversClass) => ", the receiver's class (`Self`)".to_string(),
            None => String::new(),
        };
        out.push_str(&format!("\n\n*returns: {}{}*", markdown_prose(rt), relation));
    }
    out.push_str(&formal_line(formal));
    if let Some(d) = doc {
        out.push_str(&format!("\n\n{}", d));
    }
    out
}

impl FileAnalysis {
    /// The file's language's type words (`LanguageConventions`): a mapped
    /// engine tag renders as the language's own spelling (php `array`, not
    /// `HashRef`); an unmapped tag, every class name, and every Perl
    /// analysis pass through; a recursion's back-reference is written by
    /// what its shape is the value of.
    fn type_vocab(&self) -> LanguageWords {
        LanguageWords(crate::model::conventions::conventions_of(&self.language))
    }

    /// The formal spelling of a type whose label writes a recursion's
    /// back-references by name (`μT1. { head: Numeric, tail: T1 }` beside
    /// `{ head: Numeric, tail: $n }`): what hover adds on a line of its own,
    /// so the binder is one look away. `None` where the label is formal.
    pub fn render_type_formal(&self, ty: &InferredType) -> Option<String> {
        if !ty.any_node(&mut |t| matches!(t, InferredType::Rec(_))) {
            return None;
        }
        let formal = format_type_with(ty, &FormalWords(crate::model::conventions::conventions_of(&self.language)));
        (formal != self.render_type(ty)).then_some(formal)
    }

    /// THE type-label projection for human surfaces — hover, inlay hints,
    /// signatures, completion detail all route here so a language's
    /// vocabulary can't leak on one surface and not another.
    pub fn render_type(&self, ty: &InferredType) -> String {
        format_type_with(ty, &self.type_vocab())
    }

    /// The type an inlay hint writes: shapes as their keys alone
    /// (`TypeDetail::Brief`), since an editor cuts a hint at a few dozen
    /// characters and hover carries the rest.
    pub fn render_type_brief(&self, ty: &InferredType) -> super::completion::TypeLabel {
        super::completion::type_label_in(ty, &self.type_vocab(), super::completion::TypeDetail::Brief)
    }

    /// `display_type_of` at `TypeDetail::Brief`, for an inlay hint.
    pub fn display_type_brief_of(&self, sym: &Symbol, ty: &InferredType) -> super::completion::TypeLabel {
        sym.display_type_in(ty, &self.type_vocab(), super::completion::TypeDetail::Brief)
    }

    /// `Symbol::display_type` (class/deref-aware) through the same
    /// vocabulary.
    pub fn display_type_of(&self, sym: &Symbol, ty: &InferredType) -> String {
        sym.display_type_with(ty, &self.type_vocab())
    }

    /// The NATIVE spelling a declaration would be written with for an
    /// inferred type — `None` when the pack has no native spelling for it
    /// (an ambiguous engine type, a class not visible by its leaf here, a
    /// composite). What a quick-fix may write into the source at `site`;
    /// display vocabulary (`LanguageConventions::type_label`) is a different
    /// question.
    pub fn native_type_spelling(&self, ty: &InferredType, site: Point) -> Option<String> {
        if let InferredType::ClassName(n) = ty {
            let (ns, leaf) = split_qualified(n, self.names());
            // the leaf must mean THIS class where it would be written
            let seen = self
                .leaf_namespace(leaf)
                .or_else(|| self.use_map_at(site).and_then(|m| m.own_namespace).map(str::to_string));
            return (ns.is_none() || seen.is_none() || ns.map(str::to_string) == seen)
                .then(|| leaf.to_string());
        }
        let root = format_type_root(ty);
        self.pack
            .native_type_spellings
            .iter()
            .find(|(k, _)| *k == root)
            .map(|(_, v)| v.clone())
    }

    /// Hover for `mname` dispatched on `cn`; `via` names the dynamic method
    /// variable it was reached through (`$self->$via()`).
    fn method_hover_on(
        &self,
        cn: &str,
        mname: &str,
        via: Option<&str>,
        source: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<String> {
        let class_label = |defining: &str| {
            let class = if defining != cn { format!("{} (from {})", cn, defining) } else { cn.to_string() };
            match via {
                Some(v) => format!("{} — resolved from `{}`", class, v),
                None => class,
            }
        };
        match self.resolve_method_in_ancestors(cn, mname, module_index) {
            Some(MethodResolution::Local { sym_id, class: ref defining_class, .. }) => {
                let sym = self.symbol(sym_id);
                let line = source_line_at(source, sym.selection_span.start.row);
                let returns_ty = self.find_method_return_type(cn, mname, module_index, None).filter(InferredType::is_known);
                let returns = returns_ty.as_ref().map(|rt| self.render_type(rt));
                let formal = returns_ty.as_ref().and_then(|rt| self.render_type_formal(rt));
                let doc = matches!(sym.detail, SymbolDetail::Sub { .. }).then(|| sym.doc()).flatten();
                let relation = returns.as_ref().and_then(|_| self.return_relation(sym, module_index));
                Some(format!(
                    "```perl\n{}\n```{}",
                    line.trim(),
                    callable_hover_tail(
                        Some(("class", &class_label(defining_class))),
                        returns.as_deref(),
                        formal.as_deref(),
                        relation.as_ref(),
                        doc,
                    )
                ))
            }
            Some(MethodResolution::CrossFile { ref class, ref def_module, .. }) => {
                let idx = module_index?;
                // Bridged helper lives in `def_module`; real inherited method
                // in `class`'s own module. Either name maps to a SET of files —
                // the definer may be a losing candidate.
                let module = def_module.as_deref().unwrap_or(class.as_str());
                let cached = idx.candidate_defining_sub_in_package(module, class, mname)?;
                let whole = idx.bag_present(&cached);
                let sub_info = whole.sub_info_view(mname)?;
                let sig = format_cross_file_signature(mname, &sub_info);
                // Asked of the class the call is made on first, as the local
                // arm asks, so a receiver-relative return (`return $self`,
                // php's `static`) names it; a member that ask cannot reach (a
                // helper bridged in from another module) answers with its
                // declaration's own return.
                let returns_ty = self
                    .find_method_return_type(cn, mname, module_index, None)
                    .or_else(|| sub_info.return_type(Some(idx)))
                    .filter(InferredType::is_known);
                let returns = returns_ty.as_ref().map(|rt| self.render_type(rt));
                let formal = returns_ty.as_ref().and_then(|rt| self.render_type_formal(rt));
                // The receiver check reads the defining file's refs as well
                // as its bag, so it asks for the whole copy, and only when
                // there is a return to qualify.
                let relation = returns.as_ref().and_then(|_| {
                    let full = idx.whole_present(&cached);
                    let sym = full.sub_info_view(mname)?.symbol();
                    full.return_relation(sym, module_index)
                });
                Some(format!(
                    "```perl\n{}\n```{}",
                    sig,
                    callable_hover_tail(
                        Some(("class", &class_label(class))),
                        returns.as_deref(),
                        formal.as_deref(),
                        relation.as_ref(),
                        sub_info.doc(),
                    )
                ))
            }
            None => None,
        }
    }

    /// Hover info: return display text for the symbol at cursor.
    pub fn hover_info(&self, point: Point, source: &str, module_index: Option<&dyn CrossFileLookup>) -> Option<String> {
        // Check refs first
        if let Some(r) = self.ref_at(point) {
            match self.resolved_kind(r, module_index) {
                RefKind::Variable | RefKind::ContainerAccess => {
                    // Check if this variable is also a dynamic method call target
                    // (e.g. $self->$method() where $method is a known constant).
                    // Gate on the METHOD-NAME token span, not the whole call span:
                    // a multi-line chain's MethodCall ref spans the entire
                    // expression, so `mr.span` contains the head invocant too —
                    // hovering `$schema` at the head of a chain would wrongly
                    // return the tail method's POD. The dynamic-dispatch method
                    // token IS this variable, so the point lands in
                    // `method_name_span` only for the genuine case.
                    let method_hover = self.refs.iter()
                        .find(|mr| matches!(&mr.kind, RefKind::MethodCall { method_name_span, .. }
                                if contains_point(method_name_span, point))
                            && mr.target_name != r.target_name);
                    if let Some(mr) = method_hover {
                        if matches!(mr.kind, RefKind::MethodCall { .. }) {
                            // One section per class the receiver may be; a
                            // construction asks each for its constructor.
                            let sections: Vec<String> = self
                                .receiver_classes(mr, module_index, ReceiverPolicy::Edge)
                                .iter()
                                .filter_map(|cn| {
                                    let mname = self.called_member(mr, cn, module_index)?;
                                    self.method_hover_on(cn, &mname, Some(&r.target_name), source, module_index)
                                })
                                .collect();
                            if !sections.is_empty() {
                                return Some(sections.join("\n\n---\n\n"));
                            }
                        }
                    }
                    if let Some(sym_id) = r.resolved_symbol() {
                        let sym = self.symbol(sym_id);
                        return Some(self.format_operand_hover(sym, r, source, module_index));
                    }
                    // Unresolved variable — try resolve ourselves
                    if let Some(sym) = self.resolve_variable(&r.target_name, point) {
                        return Some(self.format_operand_hover(sym, r, source, module_index));
                    }
                }
                RefKind::FunctionCall | RefKind::ImportedName => {
                    // Package-scoped: hover shows the sub whose
                    // package matches what the ref resolved to. Qualified
                    // calls match on the bare tail (symbols are keyed by
                    // bare name); the `Function` binding pins the package.
                    if let Some(sid) = self
                        .package_scoped_callable(r.unqualified_target_name(self.names()), self.call_package(r, module_index).as_deref())
                    {
                        return Some(self.format_symbol_hover(self.symbol(sid), source, module_index));
                    }
                }
                RefKind::Constant => {
                    if let Some(sym) = self.free_name_symbol(r) {
                        return Some(self.format_symbol_hover(sym, source, module_index));
                    }
                }
                RefKind::MethodCall { .. } => {
                    // One section per class the receiver may be, from the
                    // same receiver projection find_def / refs_to read; a
                    // construction asks each for its constructor.
                    let sections: Vec<String> = self
                        .receiver_classes(r, module_index, ReceiverPolicy::Edge)
                        .iter()
                        .filter_map(|cn| {
                            let method = self.called_member(r, cn, module_index)?;
                            self.method_hover_on(cn, &method, None, source, module_index)
                        })
                        .collect();
                    if !sections.is_empty() {
                        return Some(sections.join("\n\n---\n\n"));
                    }
                }
                RefKind::FieldAccess { .. } => {
                    let member = r.unqualified_target_name(self.names());
                    let on = |cn: &str| match self.resolve_field_in_ancestors(cn, member, module_index)? {
                        MethodResolution::Local { sym_id, .. } => {
                            Some(self.format_symbol_hover(self.symbol(sym_id), source, module_index))
                        }
                        MethodResolution::CrossFile { ref class, .. } => {
                            let idx = module_index?;
                            idx.visible_def_candidates(class, Acquire::Land).into_iter().find_map(|cached| {
                                let whole = idx.whole_present(&cached);
                                let sym = whole.symbols().iter().find(|s| {
                                    !matches!(s.kind, SymKind::Sub | SymKind::Method)
                                        && s.name == member
                                        && s.package.as_deref() == Some(class.as_str())
                                        && whole.symbol_is_class_content(s)
                                })?;
                                Some(whole.format_symbol_hover(sym, "", Some(idx)))
                            })
                        }
                    };
                    let sections: Vec<String> =
                        self.receiver_classes(r, module_index, ReceiverPolicy::Edge).iter().filter_map(on).collect();
                    return (!sections.is_empty()).then(|| sections.join("\n\n---\n\n"));
                }
                // A package name has no hover of its own here: the presenter
                // renders the set's candidate, so a local and a cross-file
                // package answer through the one resolution goto-def reads.
                RefKind::PackageRef | RefKind::Bareword => {}
                RefKind::HashKeyAccess { .. } => {
                    // The defs of the first owner that declares the key.
                    let owners = self.key_owner(r, module_index);
                    let first = owners.declaring(|o| self.hash_key_defs_for_owner(o).iter().any(|d| d.name == r.target_name)).next().cloned();
                    if let Some(owner) = first {
                        let defs = self.hash_key_defs_for_owner(&owner);
                        let matching: Vec<_> = defs.iter()
                            .filter(|d| d.name == r.target_name)
                            .collect();
                        if !matching.is_empty() {
                            let lines: Vec<String> = matching.iter()
                                .map(|d| {
                                    let line = source_line_at(source, d.span.start.row);
                                    format!("- `{}`", line.trim())
                                })
                                .collect();
                            return Some(format!("**Hash key `{}`**\n\n{}", r.target_name, lines.join("\n")));
                        }
                    }
                }
                RefKind::DispatchCall { dispatcher, .. } => {
                    if let Some(key) = r.handler_key() {
                        return Some(self.format_handler_hover(key, Some(dispatcher), module_index));
                    }
                }
            }
        }

        // Check symbols
        if let Some(sym) = self.symbol_at(point) {
            // Handler symbols get a specialized multi-registration hover
            // (stacked defs, dispatcher list, param shapes).
            if let SymbolDetail::Handler { owner, qualifier, .. } = &sym.detail {
                let read = qualifier.as_ref().and_then(|q| self.handler_qualifier(q, module_index));
                let key = HandlerKey { owner, name: &sym.name, qualifier: read.as_deref() };
                return Some(self.format_handler_hover(key, None, module_index));
            }
            return Some(self.format_symbol_hover(sym, source, module_index));
        }

        None
    }

    /// The DEFINITION site of data member `field` on `class` (or an
    /// ancestor): the field symbol's file + selection span. `None` path = the
    /// field lives in THIS analysis (current file); `Some(path)` = a
    /// cross-file class. Drives goto-def on `obj->field`. Same cross-file
    /// ancestor walk as member completion.
    /// `field: type` for hover on `obj->field`, resolved through the SAME
    /// `resolve_method_in_ancestors` walk goto-def uses — no parallel walk.
    /// Type read from the field's OWNING analysis; rendered via the one
    /// `display_type` projection.
    pub fn member_hover(
        &self,
        class: &str,
        field: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<String> {
        let render = |analysis: &FileAnalysis, sym: &Symbol| {
            let base = match analysis.inferred_type_via_bag_ctx(field, crate::model::witnesses::ReadPoint::position(sym.span.end), module_index)
            {
                Some(ty) => format!("{}: {}", field, self.display_type_of(sym, &ty)),
                None => field.to_string(),
            };
            // A union member shares storage with its siblings — surface the
            // overlay so the reader sees what else lives in those bytes.
            match analysis.union_overlay(sym, module_index) {
                Some(sibs) if !sibs.is_empty() => {
                    format!("{} — union member (overlays {})", base, sibs.join(", "))
                }
                _ => base,
            }
        };
        match self.resolve_method_in_ancestors(class, field, module_index)? {
            MethodResolution::Local { sym_id, .. } => Some(render(self, self.symbol(sym_id))),
            MethodResolution::CrossFile { class, .. } => {
                let idx = module_index?;
                // The declaring file is whichever of `class`'s candidates
                // holds the field, not the name-slot winner. `render` reads
                // the field's flow type from its OWNING bag — the symbol
                // scan needs symbols too; take the whole view.
                idx.visible_def_candidates(&class, Acquire::Land).iter().find_map(|cached| {
                    let full = idx.whole_present(cached);
                    let sym = full.symbols.iter().find(|s| {
                        matches!(s.kind, SymKind::Variable | SymKind::Field)
                            && s.name == field
                            && s.package.as_deref() == Some(class.as_str())
                            && full.symbol_is_class_content(s)
                    })?;
                    Some(render(&full, sym))
                })
            }
        }
    }

    /// Hover text for a `Handler` symbol or `DispatchCall` ref. Shows
    /// every stacked registration with its param shape, lists the
    /// dispatcher methods that route to it, and names the owning class.
    /// Walks the module index too so consumer-file hovers cross-file
    /// back to the producer's registrations — critical for the common
    /// case where events are defined in a lib and emitted from scripts.
    pub(super) fn format_handler_hover(
        &self,
        key: HandlerKey<'_>,
        active_dispatcher: Option<&str>,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> String {
        let owner = key.owner;
        // A rail, or a receiver no index typed, has no class to gather
        // stacked registrations under; the header renders and the
        // class-keyed gathers below find nothing.
        let class = owner.class().unwrap_or("");

        // Gather stacked registrations from this file first, then any
        // additional ones in the workspace/dependency cache. Each entry
        // is `(line_number, display_params)` rather than a `&Symbol`
        // reference so cross-file handlers (owned by other
        // FileAnalyses) flow through the same formatting path.
        let here: Vec<&Symbol> = self.symbols.iter().filter(|s| self.handler_answers(s, key, module_index)).collect();
        let mut registrations: Vec<(usize, Vec<String>)> = here.iter()
            .filter_map(|s| match &s.detail {
                SymbolDetail::Handler { params, .. } => Some((s.selection_span.start.row + 1, display_handler_params(params))),
                _ => None,
            })
            .collect();
        let cross_file = module_index.map(|idx| handler_registrations(idx, key)).unwrap_or_default();
        // The name as a dispatch spells it: the qualifier joined by the
        // separator its registrations declare.
        let sep = here.iter().copied().chain(cross_file.iter().map(|(_, s)| s)).find_map(|s| match &s.detail {
            SymbolDetail::Handler { qualifier: Some(q), .. } => Some(q.sep.as_str()),
            _ => None,
        });
        let name = match (key.qualifier, sep) {
            (Some(q), Some(sep)) => format!("{q}{sep}{}", key.name),
            _ => key.name.to_string(),
        };
        for (_, sym) in &cross_file {
            if let SymbolDetail::Handler { params, .. } = &sym.detail {
                registrations.push((sym.selection_span.start.row + 1, display_handler_params(params)));
            }
        }
        registrations.sort();
        registrations.dedup();

        // Dispatchers: union across stacked registrations, current-file only
        // (plugins declare them consistently, no need to walk deps).
        // Union dispatcher lists across the current-file registrations.
        let mut dispatchers: Vec<String> = here.iter()
            .filter_map(|s| match &s.detail {
                SymbolDetail::Handler { dispatchers, .. } => Some(dispatchers.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        // Only cross-file registrations: theirs name the dispatchers.
        if dispatchers.is_empty() {
            for (_, sym) in &cross_file {
                if let SymbolDetail::Handler { dispatchers: ds, .. } = &sym.detail {
                    dispatchers.extend(ds.clone());
                }
            }
        }
        dispatchers.sort();
        dispatchers.dedup();

        let mut text = String::new();
        text.push_str(&format!("**handler `{}`** on `{}`\n\n", name, class));

        if registrations.is_empty() {
            text.push_str("*no handler registered in this workspace — dispatch will be a no-op*");
            return text;
        }

        let plural = if registrations.len() == 1 { "" } else { "s" };
        text.push_str(&format!(
            "*{} registration{} stack{}:*\n\n",
            registrations.len(),
            plural,
            if registrations.len() == 1 { "s" } else { "" },
        ));

        for (line, display) in &registrations {
            text.push_str(&format!(
                "- **line {}:** `({})`\n",
                line,
                display.join(", "),
            ));
        }

        if !dispatchers.is_empty() {
            text.push_str(&format!(
                "\n*Dispatch via:* `{}`",
                dispatchers.iter()
                    .map(|d| {
                        if Some(d.as_str()) == active_dispatcher {
                            format!("**->{}(...)**", d)
                        } else {
                            format!("->{}(...)", d)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            ));
        }

        text
    }

    /// Hover on a variable mention. The operand of a use as a reference
    /// (`@{$records}`, `$cb->()`) shows what the use demands of it, since
    /// the program dies there on anything else: the value read at the
    /// mention met with the use's needs. The use's own verdict reads the
    /// value that flows in (`deref_receiver_sites`).
    fn format_operand_hover(&self, sym: &Symbol, r: &Ref, source: &str, module_index: Option<&dyn CrossFileLookup>) -> String {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let scope = self.scope_at(r.span.start).unwrap_or(ScopeId(0));
        let place = Place::variable(self.variable_binding_of(&r.target_name, r.span.start, scope).0);
        let needs = self.witnesses.iter_attachment(&WitnessAttachment::Uses(Box::new(WitnessAttachment::Place(Box::new(place))))).find_map(|w| match &w.payload {
            WitnessPayload::Used { needs, operand } if operand.start <= r.span.start && r.span.end <= operand.end => Some(*needs),
            _ => None,
        });
        self.symbol_hover_with(sym, source, r.read_point(), needs, module_index)
    }

    pub(super) fn format_symbol_hover(
        &self,
        sym: &Symbol,
        source: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> String {
        self.format_symbol_hover_at(sym, source, crate::model::witnesses::ReadPoint::position(sym.selection_span.end), module_index)
    }

    pub(super) fn format_symbol_hover_at(
        &self,
        sym: &Symbol,
        source: &str,
        at: crate::model::witnesses::ReadPoint,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> String {
        self.symbol_hover_with(sym, source, at, None, module_index)
    }

    fn symbol_hover_with(
        &self,
        sym: &Symbol,
        source: &str,
        at: crate::model::witnesses::ReadPoint,
        demanded: Option<crate::model::witnesses::Use>,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> String {
        let line = source_line_at(source, sym.span.start.row);
        let mut text = format!("```perl\n{}\n```", line.trim());

        // Append inferred type for variables/fields (bag-routed so
        // framework / branch / arity rules refine the answer). The index lets
        // a role-contract param type (`$c` in a Catalyst action) resolve
        // through cross-file ancestry via the `ReceiverGated` gate.
        if matches!(sym.kind, SymKind::Variable | SymKind::Field) {
            let read = self.inferred_type_via_bag_ctx(&sym.name, at, module_index);
            let read = match demanded {
                Some(by) => Some(read.unwrap_or(InferredType::Unknown).used(by, &super::Unordered)),
                None => read,
            };
            if let Some(it) = read.filter(InferredType::is_known)
            {
                text.push_str(&format!("\n\n*type: {}*", markdown_prose(&self.render_type(&it))));
                text.push_str(&formal_line(self.render_type_formal(&it).as_deref()));
            }
        }

        // Append return type + preceding/POD doc for subs/methods.
        if matches!(sym.kind, SymKind::Sub | SymKind::Method) {
            // Disambiguate `Foo::run` vs `Bar::run` by showing the
            // owning package. Without this, two same-named subs in
            // different packages both render identical hover text
            // and the user can't tell which one the LSP resolved to.
            let is_sub = matches!(sym.detail, SymbolDetail::Sub { .. });
            let returns_ty = is_sub
                .then(|| self.symbol_return_type_via_bag_ctx(sym.id, None, module_index))
                .flatten()
                .filter(InferredType::is_known);
            let returns = returns_ty.as_ref().map(|rt| self.render_type(rt));
            let formal = returns_ty.as_ref().and_then(|rt| self.render_type_formal(rt));
            let relation = returns.as_ref().and_then(|_| self.return_relation(sym, module_index));
            text.push_str(&callable_hover_tail(
                sym.package.as_deref().map(|p| ("package", p)),
                returns.as_deref(),
                formal.as_deref(),
                relation.as_ref(),
                is_sub.then(|| sym.doc()).flatten(),
            ));
        }

        text
    }

}
