//! Framework synthesis: `has` (Moo/Moose/Mojo::Base), extends/requires,
//! DBIC components, Sub::Exporter config, and isa-constraint mapping.

use super::*;
use crate::cst::{LiteralShape, NodeExt};

impl<'a> Builder<'a> {
    /// Synthesize accessor methods from `has` calls in Moo/Moose/Mojo::Base classes.
    /// Handle Moose/Moo `extends 'Parent::Class', ...` — register parent classes.
    /// `requires LIST` in a role — each name is a method CONTRACT the
    /// composing class must fulfill. Synthesize a Method symbol per
    /// name (span = the name's own atom, rule #7) so `$self->name`
    /// resolves inside the role: the unresolved-method hint stays
    /// quiet, goto-def lands on the contract, completion offers it.
    /// Names also land in `role_requires` — the input for the future
    /// composer-mismatch diagnostic.
    pub(super) fn visit_requires_call(&mut self, node: Node<'a>, pkg: &str) {
        let Some(args) = node.field(Field::Arguments) else { return };
        let names = self.extract_string_list(args);
        for (name, span) in &names {
            let sid = self.add_symbol(
                name.to_string(),
                SymKind::Method,
                *span,
                *span,
                SymbolDetail::Sub {
                    params: vec![],
                    is_method: true,
                    doc: Some(format!(
                        "**Required** by role `{pkg}` — the composing class must provide it.",
                    )),
                    opaque_return: false,
                    is_constant: false,
                    lexical: false,
                    returns_own_keys: false,
                    installs: None,
                    prototype: None,
                },
            );
            self.symbols.edit(sid, |s| *s.flags |= crate::model::file_analysis::SymbolFlags::CONTRACT);
        }
        self.role_requires
            .entry(pkg.to_string())
            .or_default()
            .extend(names.into_iter().map(|(n, _)| n.into()));
    }

    /// `extends LIST` assigns `@ISA`: the parents a `use parent` or an earlier
    /// `extends` gave are gone. A role is composed, not inherited, so the ones
    /// `with` named stay.
    pub(super) fn visit_extends_call(&mut self, node: Node<'a>, pkg: &str) {
        self.extended_packages.insert(pkg.to_string());
        let mut parents = self.named_classes(node, pkg);
        if !parents.is_empty() {
            parents.extend(self.composed_roles.get(pkg).into_iter().flatten().cloned());
            self.package_parents.replace(pkg.to_string(), parents);
        }
    }

    pub(super) fn visit_with_call(&mut self, node: Node<'a>, pkg: &str) {
        let roles = self.named_classes(node, pkg);
        if !roles.is_empty() {
            self.composed_roles.entry(pkg.to_string()).or_default().extend(roles.iter().cloned());
            self.package_parents.extend(pkg.to_string(), roles);
        }
    }

    /// The classes an `extends` or `with` call names, each with its ref.
    fn named_classes(&mut self, node: Node<'a>, pkg: &str) -> Vec<String> {
        let Some(args) = node.field(Field::Arguments) else { return Vec::new() };
        let (named, residue) = crate::cst::string_list_with_residue(args, self.source, &mut |n| self.fold_list_item(n));
        // A parent we couldn't fold (`with ReportProxy(type => ...)` —
        // a runtime-generated role) makes this package's ancestry
        // incomplete: record the fact so `class_has_unresolved_ancestor`
        // keeps inheritance-dependent consumers honest-silent.
        if residue {
            self.package_parents.mark_dynamic(pkg.to_string());
        }
        let parents: Vec<String> = named.into_iter().map(|(s, _)| s.into()).collect();
        if !parents.is_empty() {
            let parent_set: std::collections::HashSet<&str> = parents.iter().map(|s| s.as_str()).collect();
            self.emit_refs_for_strings(node, &parent_set, RefKind::PackageRef, None);
        }
        parents
    }

    /// Wire each framework base (`Moo::Object`, …) as its package's last
    /// parent, so `->new` resolves to the base's real constructor — or, with
    /// the base uninstalled, `class_has_unresolved_ancestor` keeps the
    /// method checks silent instead of guessing.
    pub(super) fn apply_framework_bases(&mut self) {
        let mut bases: Vec<(String, String)> = std::mem::take(&mut self.framework_bases)
            .into_iter()
            .filter(|(pkg, _)| !self.extended_packages.contains(pkg))
            .collect();
        // `package_parents` draws a generation per write; a stable order
        // keeps the build deterministic.
        bases.sort();
        for (pkg, base) in bases {
            if pkg == base || self.package_parents.get(&pkg).is_some_and(|ps| ps.contains(&base)) {
                continue;
            }
            self.package_parents.push(pkg, base);
        }
    }

    /// Handle `__PACKAGE__->load_components('+Full::Name', 'Short::Name')` and
    /// `load_own_components`. Bare names are prefixed with `base_ns`
    /// (`DBIx::Class` for `load_components`, the CURRENT package for
    /// `load_own_components` — DBIC's own-namespace mixin loader:
    /// `DBIx::Class::Relationship->load_own_components('CascadeActions')` pulls
    /// in `DBIx::Class::Relationship::CascadeActions`); `+` prefix means fully
    /// qualified. Both register the component as a parent so method resolution
    /// and the implementations fan-out see the composed mixin.
    pub(super) fn visit_load_components(&mut self, node: Node<'a>, base_ns: &str) {
        let pkg = match self.current_package.clone() {
            Some(p) => p,
            None => return,
        };
        let args = match node.field(Field::Arguments) {
            Some(a) => a,
            None => return,
        };
        let components: Vec<String> = self.extract_string_names(args).into_iter()
            .map(|name| {
                if let Some(stripped) = name.strip_prefix('+') {
                    stripped.to_string()
                } else {
                    format!("{}::{}", base_ns, name)
                }
            })
            .collect();
        if !components.is_empty() {
            self.package_parents.extend(pkg, components);
        }
    }

    /// Publish a multi-arm `UnionOnArgs` ReturnExpr on
    /// `Member{current_package, name}` so cross-symbol arity
    /// dispatch routes through one class-keyed declaration instead of
    /// whichever sym the "primary" rule picked first. A name with
    /// multiple syms (Mojo/Moo getter `name()` + writer `name($v)`)
    /// shares `(class, name)`; the writer's arm (`ArgGuard::WRITER`) and the
    /// getter's (`READER`) both attach here and the reducer picks by the count
    /// (without this, `level(1)` returns the getter's `String` instead
    /// of the writer's invocant type). Class-keyed so `Sweet::flavor` /
    /// `Sour::flavor` stay independent. A call's `Invoke` (direct,
    /// coderef-of-method, dynamic-method) hits this attachment with its
    /// call-site receiver, so substitution answers uniformly.
    ///
    /// Branch ordering is the caller's responsibility (each framework
    /// knows its arm shape): `Empty` / `Exact(N)` first, `AtLeast(N)`
    /// next, `Any` last — `UnionOnArgs` is first-match.
    ///
    /// The per-Symbol answer + provenance is published separately by
    /// `record_framework_accessor_witness`. No-op when `current_package`
    /// is unset (file-scoped accessors have no class slot).
    ///
    /// Held until every declaration of the name is known
    /// (`publish_accessor_unions`): a `has` another declaration replaced says
    /// nothing of the class's member.
    pub(super) fn publish_class_accessor_union(
        &mut self,
        getter: SymbolId,
        branches: Vec<(crate::model::witnesses::ArgGuard, crate::model::witnesses::ReturnExpr)>,
    ) {
        if !branches.is_empty() {
            self.accessor_unions.push((getter, branches));
        }
    }

    pub(super) fn publish_accessor_unions(&mut self) {
        use crate::model::witnesses::{ReturnExpr, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let zero = Span { start: Point { row: 0, column: 0 }, end: Point { row: 0, column: 0 } };
        for (getter, branches) in std::mem::take(&mut self.accessor_unions) {
            let getter = &self.symbols[getter.0 as usize];
            let Some(class) = getter.package.clone().filter(|_| !getter.flags.stands_behind()) else { continue };
            let member = WitnessAttachment::returns_of(class, getter.name.clone());
            self.push_witness(Witness {
                attachment: member,
                source: WitnessSource::Builder("framework_accessor_returnexpr".into()),
                payload: WitnessPayload::ReturnExpr(ReturnExpr::UnionOnArgs { branches }),
                span: zero,
            });
        }
    }

    /// Record a framework-synthesized accessor's per-Symbol answer
    /// in the bag and stamp its provenance. `return_expr` is the
    /// arity-gated return for THIS specific symbol (a getter sym
    /// answers `(READER, Concrete(getter_type))`; a fluent writer
    /// sym answers `(WRITER, Receiver)`; a Moo rw writer
    /// answers `(WRITER, Concrete(isa_type))`). When the
    /// caller has no meaningful return to declare (Mojo `has 'name'`
    /// getter with no default), pass `None` — the function still
    /// records `TypeProvenance::FrameworkSynthesis` so dump-package
    /// reports the accessor's origin, but pushes no bag witness.
    ///
    /// The per-Symbol UnionOnArgs is the canonical answer (gated
    /// to its specific arity). Cross-symbol dispatch (getter+
    /// writer pair sharing `(class, name)`) is published by
    /// `publish_class_accessor_union` as a multi-arm UnionOnArgs
    /// on `Member{owner, name}` so per-arity callers route
    /// to the right arm regardless of which sym they hit first.
    pub(super) fn record_framework_accessor_witness(
        &mut self,
        sym_id: SymbolId,
        name: &str,
        return_expr: Option<(crate::model::witnesses::ArgGuard, crate::model::witnesses::ReturnExpr)>,
        framework: &str,
        reason: String,
    ) {
        use crate::model::witnesses::{
            ReturnExpr, Witness, WitnessAttachment, WitnessPayload, WitnessSource,
        };
        // Provenance always recorded — even when there's no return
        // to publish, dump-package can answer "where did this sym
        // come from".
        self.type_provenance.insert(
            sym_id,
            TypeProvenance::FrameworkSynthesis {
                framework: framework.to_string(),
                reason,
            },
        );
        let Some((guard, expr)) = return_expr else { return };
        let zero = Span {
            start: Point { row: 0, column: 0 },
            end: Point { row: 0, column: 0 },
        };
        let union = ReturnExpr::UnionOnArgs {
            branches: vec![(guard, expr)],
        };
        self.push_witness(Witness {
            attachment: WitnessAttachment::Symbol(sym_id),
            source: WitnessSource::Builder("framework_accessor".into()),
            payload: WitnessPayload::ReturnExpr(union),
            span: zero,
        });
        // Cross-class dispatch lives on the multi-arm `UnionOnArgs`
        // pushed once per Mojo attribute in `visit_has_call`'s
        // MojoBase branch, and on writeback's primary slot for Moo
        // accessors (writer returns same as getter, so the primary
        // answers either arity correctly via `MemberReturnsReducer`).
        // Don't re-emit at the class-scoped attachment here — would
        // create overlapping single-arm unions that conflict with
        // the comprehensive multi-arm one.
        let _ = name;
    }

    /// A `has` getter's return: what its slot holds, read as a stored
    /// place (`ReturnExpr::StoredDefault`), with `default` (its value and
    /// the default's span) what the slot starts as, else what the method
    /// `built` returns, beside every write to it.
    /// `set_by`: the methods that change the slot of an object already made.
    fn slot_getter_return(
        &mut self,
        name: &str,
        declared: Span,
        default: Option<(crate::model::witnesses::WitnessAttachment, Span)>,
        built: Option<String>,
        set_by: &[String],
    ) -> Option<(crate::model::witnesses::ArgGuard, crate::model::witnesses::ReturnExpr)> {
        use crate::model::witnesses::{ReturnExpr, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let class = self.current_package.clone()?;
        let owner = class.clone();
        let holds = WitnessAttachment::holds_of(class.clone(), crate::model::conventions::PERL_CONVENTIONS.member_spaces.values, name.to_string());
        // A setter's one-argument calls (`$o->name($x)`) store in the slot:
        // their writes, filed under the callable, are an arm of it.
        for setter in set_by {
            self.push_witness(Witness {
                attachment: holds.clone(),
                source: WitnessSource::Builder("slot_setter".into()),
                payload: WitnessPayload::Edge(WitnessAttachment::holds_of(class.clone(), crate::model::file_analysis::NamespaceId::CALLABLES, setter.clone())),
                span: declared,
            });
        }
        let starts = default.map(|(from, span)| (from, false, span)).or_else(|| Some((WitnessAttachment::returns_of(owner, built?), true, declared)));
        if let Some((from, called, span)) = starts {
            self.push_witness(Witness {
                attachment: holds.clone(),
                source: WitnessSource::Builder("slot_default".into()),
                payload: WitnessPayload::Starts { from, called },
                span,
            });
        }
        Some((
            crate::model::witnesses::ArgGuard::READER,
            ReturnExpr::StoredDefault(Box::new(ReturnExpr::Of(holds))),
        ))
    }

    /// The value a `has` default gives, and where it is written: a callable is
    /// one the framework calls, so it gives what it returns. `undef` gives
    /// none.
    fn default_value(&mut self, n: Node<'a>) -> Option<(crate::model::witnesses::WitnessAttachment, Span)> {
        self.emit_expr_witness(n);
        let value = match self.passed_callable(n) {
            Some(callable) => self.coderef_return_edge_for(callable)?,
            None if n.is(Kind::UndefExpression) => return None,
            None => crate::model::witnesses::WitnessAttachment::Expr(node_to_span(n)),
        };
        Some((value, node_to_span(n)))
    }

    /// The names a keyword's first argument gives it (`has x => …`,
    /// `around ['a', 'b'] => …`): a word, or an arrayref of them.
    pub(super) fn named_first(&self, first: Node<'a>) -> Vec<(KnownText, Span)> {
        match first.kind_of() {
            Kind::StringLiteral | Kind::InterpolatedStringLiteral => crate::cst::string_value(first, self.source).into_iter().collect(),
            Kind::Bareword | Kind::AutoquotedBareword => KnownText::word(first, self.source).map(|word| (word, node_to_span(first))).into_iter().collect(),
            // Literal arrayref (`has ['a','b']`) or a ref to a constant
            // array (`has \@attrs` where `my @attrs = qw/.../`) flatten
            // through the constant-fold seam: `extract_array_attr_names`
            // → `string_list` resolves `\@attrs` against the constant table.
            // NOT a bare `has @attrs` — that SPLATS the array into the call
            // (`has 'a', 'b', is => …`), a different declaration entirely,
            // so the `array` node is intentionally excluded. A non-constant
            // arrayref folds to nothing and stays unclaimed.
            Kind::AnonymousArrayExpression | Kind::RefgenExpression => {
                let mut names = Vec::new();
                self.extract_array_attr_names(first, &mut names);
                names
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn visit_has_call(&mut self, node: Node<'a>, mode: FrameworkMode) {
        // Extract attribute names and options from the `has` call arguments.
        // CST: ambiguous_function_call_expression
        //   function: "has"
        //   arguments: list_expression
        //     [0] string_literal 'name' | anonymous_array_expression [qw(a b)]
        //     [1] list_expression (is => 'ro', isa => 'Str')   -- options (Moo/Moose)
        //          OR absent (Mojo::Base: has 'name' or has 'name' => 'default')
        let mut attr_names: Vec<(KnownText, Span)> = Vec::new();
        let mut is_value: Option<KnownText> = None;
        let mut isa_value: Option<KnownText> = None;
        // The `isa` value NODE — for a parametric constraint
        // (`InstanceOf['Foo']`) `extract_node_string` drops the value
        // (it isn't a bareword/string), so the node is the only handle.
        // Read structurally, never re-parsed.
        let mut isa_value_node: Option<crate::cst::Element<'a>> = None;
        let mut mojo_default_node: Option<Node<'a>> = None;
        // The constructor key's own spelling, when the framework's option
        // gives one: `Some(None)` is `undef`, no key at all.
        let mut ctor_key: Option<Option<(String, Span)>> = None;
        let fill_options = self.current_package.as_ref().and_then(|p| self.fill_options.get(p)).cloned();
        // What the constructor puts in the slot where the call leaves the
        // attribute out, and whether what it puts there stands.
        let mut default_node: Option<Node<'a>> = None;
        let mut builder: Option<String> = None;
        let mut kept = fill_options.is_some();
        let mut set_by: Vec<String> = Vec::new();
        // The attributes of a parent respelled in part (`has '+x'`).
        let mut changed: Vec<String> = Vec::new();
        let ctor_key_option = self.current_package.as_ref().and_then(|p| self.ctor_key_options.get(p)).cloned();

        // Get the arguments node
        let args = match node.field(Field::Arguments) {
            Some(a) => a,
            None => return,
        };

        // The arguments node might be a list_expression or a single node
        let args_children: Vec<Node> = if crate::cst::is_list_literal(args) {
            crate::cst::children_without_trivia(args)
        } else {
            // Single argument (e.g., has 'name')
            vec![args]
        };

        let mut first_named_idx: Option<usize> = None;
        for (idx, child) in args_children.iter().enumerate() {
            if !child.is_named() { continue; }
            first_named_idx = Some(idx);
            for (text, span) in self.named_first(*child) {
                match text.strip_prefix('+') {
                    Some(parents) => changed.push(parents.to_string()),
                    None => attr_names.push((text, span)),
                }
            }
            break;
        }

        // What the child's options make of the parent's slot is not read, so
        // its class answers for it.
        // TODO(changed-attributes): `has '+x' => (default => …)` keeps the
        // parent's other options. Rule: a fill that names only what it changes,
        // merged over the parent's where the constructor reads both.
        if let (Some(class), true) = (self.current_package.clone(), kept) {
            self.declared_fills.extend(changed.into_iter().map(|slot| super::constructors::DeclaredFill {
                class: class.clone(),
                fill: crate::model::witnesses::Fill { slot, key: None, otherwise: None },
                field: None,
            }));
        }
        if attr_names.is_empty() { return; }
        // The accessor each attr name minted, paired with its constructor
        // key below (`Symbol::declared_with`).
        let mut accessor_ids: Vec<(String, SymbolId)> = Vec::new();

        // After first arg: options (Moo/Moose) or default value (Mojo::Base).
        // Both the nested `=> (is => ...)` and the flat `, is => ...` forms
        // route through `has_option_pairs`.
        let rest: Vec<Node> = first_named_idx
            .map(|first| args_children[first + 1..].to_vec())
            .unwrap_or_default();
        if mode == FrameworkMode::MojoBase {
            mojo_default_node = rest.iter().copied().find(|c| c.is_named());
        } else {
            for (key, value) in self.has_option_pairs(&rest) {
                let key = self.extract_element_string(&key);
                if ctor_key.is_none() && key.is_some() && key.as_deref() == ctor_key_option.as_deref() {
                    ctor_key = Some(match &value {
                        crate::cst::Element::Node(n) if n.is(Kind::UndefExpression) => None,
                        crate::cst::Element::Node(n) => {
                            self.extract_node_string(*n).map(|k| (k.into(), crate::cst::string_content_span(*n)))
                        }
                        crate::cst::Element::Word { text, span, .. } => Some((text.to_string(), *span)),
                    });
                    continue;
                }
                if let Some(options) = &fill_options {
                    let named = key.as_deref();
                    kept &= !options.unkept.iter().any(|o| Some(o.as_str()) == named);
                    if named.is_some_and(|k| options.set_by.iter().any(|o| o == k)) {
                        // One spelled `1` is named by the framework.
                        set_by.push(self.extract_element_string(&value).map(Into::into).unwrap_or_default());
                    }
                    if let crate::cst::Element::Node(n) = &value {
                        if named == Some(options.default.as_str()) {
                            default_node = Some(*n);
                        } else if named == Some(options.builder.as_str()) {
                            builder = match self.passed_callable(*n) {
                                Some(_) => {
                                    default_node = Some(*n);
                                    None
                                }
                                None if n.is(Kind::Number) => Some(String::new()),
                                None => {
                                    // The option names a method and declares
                                    // none: the class, a child or the class a
                                    // role goes into writes it.
                                    if let (Some((name, at)), Some(class)) = (crate::cst::string_value(*n, self.source), self.current_package.clone()) {
                                        self.push_method_named(name.into(), Self::receiver_at_node(class), at, true);
                                    }
                                    self.extract_node_string(*n).map(Into::into)
                                }
                            };
                        } else if named.is_some_and(|k| options.built_by.iter().any(|o| o == k)) && builder.is_none() {
                            builder = Some(String::new());
                        }
                    }
                }
                match key.as_deref() {
                    Some("is") => {
                        if is_value.is_none() {
                            is_value = self.extract_element_string(&value);
                        }
                    }
                    Some("isa") => {
                        if isa_value.is_none() {
                            isa_value = self.extract_element_string(&value);
                        }
                        if isa_value_node.is_none() {
                            isa_value_node = Some(value);
                        }
                    }
                    _ => {}
                }
            }
        }

        if let (Some(options), None, None) = (&fill_options, &builder, default_node) {
            if options.built.is_some() && options.built.as_deref() == is_value.as_deref() {
                builder = Some(String::new());
            }
        }
        let builder_of = |attr: &str| {
            let named = builder.as_ref()?;
            Some(match (named.is_empty(), &fill_options) {
                (true, Some(options)) => format!("{}{}", options.builder_prefix, attr),
                _ => named.clone(),
            })
        };
        // A builder named after its attribute is renamed with it.
        if let Some(class) = &self.current_package {
            for (attr, _) in &attr_names {
                if let Some(method) = builder_of(attr) {
                    self.attr_projections.push(crate::model::file_analysis::AttrProjection::accessor(class.clone(), attr.to_string(), method));
                }
            }
        }

        // The type the isa value states
        let return_type = match mode {
            FrameworkMode::Moo | FrameworkMode::Moose => {
                // A spelling (`'Str'`, `'My::Class'`, `InstanceOf['Foo']`)
                // folds through the vocabulary; any other value (`isa =>
                // $t`) is read at query time for what it constrains.
                isa_value_node.and_then(|value| match value {
                    crate::cst::Element::Node(n) => self.isa_type_of(n, mode),
                    crate::cst::Element::Word { text, .. } => self
                        .isa_type_of_string(&text, mode)
                        .map(crate::model::witnesses::ReturnExpr::from),
                })
            }
            FrameworkMode::MojoBase => {
                // Fluent return: ClassName(current_package)
                self.current_package
                    .as_ref()
                    .map(|pkg| StatedType::class(pkg.as_str()).into())
            }
        };

        // Determine what accessors to synthesize
        match mode {
            FrameworkMode::Moo | FrameworkMode::Moose => {
                let is = is_value.as_deref();
                match is {
                    Some("bare") => return, // no accessor
                    None => return,         // no `is` = no accessor (Moo/Moose default)
                    _ => {}
                }
                let is_rw = matches!(is, Some("rw"));
                let is_rwp = matches!(is, Some("rwp"));
                let default_value = default_node.filter(|_| kept).and_then(|n| self.default_value(n));

                let framework = match mode {
                    FrameworkMode::Moo => "Moo",
                    FrameworkMode::Moose => "Moose",
                    FrameworkMode::MojoBase => unreachable!(),
                };
                for (name, sel_span) in &attr_names {
                    // Getter (always present for ro/rw/lazy/rwp)
                    let getter_id = self.add_symbol(
                        name.to_string(),
                        SymKind::Method,
                        node_to_span(node),
                        *sel_span,
                        SymbolDetail::Sub {
                            params: vec![],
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
                    accessor_ids.push((name.to_string(), getter_id));
                    if return_type.is_some() {
                        self.symbols.edit(getter_id, |s| *s.flags |= crate::model::file_analysis::SymbolFlags::DECLARED_RETURN);
                    }
                    // Moo/Moose getter: the object alone → isa-derived type
                    // (when known). When `isa` doesn't pin a type
                    // we still record provenance via `None` so
                    // dump-package shows the synth origin.
                    // A getter with no `isa` returns what the slot holds.
                    let mut set_by = set_by.clone();
                    if is_rw {
                        set_by.push(name.to_string());
                    } else if is_rwp {
                        set_by.push(format!("_set_{}", name));
                    }
                    let built = builder_of(name).filter(|_| kept);
                    let class = self.current_package.clone();
                    if let (Some(class), true) = (class, fill_options.is_some()) {
                        use crate::model::witnesses::{Fill, FillFrom, FillsOver, Otherwise};
                        let own = || match &ctor_key {
                            None => Some(name.to_string()),
                            Some(spelled) => spelled.as_ref().map(|(key, _)| key.clone()),
                        };
                        let from = default_value.as_ref().map(|(value, _)| FillFrom::Value(value.clone())).or(built.clone().map(FillFrom::Method));
                        self.declared_fills.push(super::constructors::DeclaredFill {
                            class,
                            fill: Fill {
                                slot: name.to_string(),
                                key: kept.then(own).flatten(),
                                // One that starts alike in every object and
                                // may be set since is the class's to tell.
                                otherwise: from.filter(|_| set_by.is_empty()).map(|from| Otherwise { from, over: FillsOver::Absent }),
                            },
                            field: None,
                        });
                    }
                    let getter_arm = match return_type.clone() {
                        Some(t) => Some((crate::model::witnesses::ArgGuard::READER, t)),
                        None => self.slot_getter_return(name, *sel_span, default_value.clone(), built, &set_by),
                    };
                    self.record_framework_accessor_witness(
                        getter_id,
                        name,
                        getter_arm,
                        framework,
                        format!("{} `has '{}'` getter (isa)", framework, name),
                    );
                    // Setter for rw — same isa type at arity ≥ 1
                    // (Moo/Moose writers return the new value, not
                    // the invocant).
                    if is_rw {
                        let writer_id = self.add_symbol(
                            name.to_string(),
                            SymKind::Method,
                            node_to_span(node),
                            *sel_span,
                            SymbolDetail::Sub {
                                params: vec![ParamInfo {
                                    name: "$val".into(),
                                    default: None,
                                    pass: ParamPass::Positional,
                    key: None, invocant: crate::model::file_analysis::Invocant::No,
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
                        // Same name+span as the getter — hide so the outline
                        // shows one entry per `has` attribute, not a
                        // reader+writer pair.
                        self.symbols.edit(writer_id, |s| s.presentation.hide_in_outline = true);
                        if return_type.is_some() {
                            self.symbols.edit(writer_id, |s| *s.flags |= crate::model::file_analysis::SymbolFlags::DECLARED_RETURN);
                        }
                        let writer_arm = return_type.clone().map(|t| (crate::model::witnesses::ArgGuard::WRITER, t));
                        self.record_framework_accessor_witness(
                            writer_id,
                            name,
                            writer_arm,
                            framework,
                            format!("{} `has '{}'` rw writer", framework, name),
                        );
                    }
                    // Private writer for rwp (Moo only) — same shape
                    // as rw writer.
                    if is_rwp {
                        let writer_name = format!("_set_{}", name);
                        let writer_id = self.add_symbol(
                            writer_name.clone(),
                            SymKind::Method,
                            node_to_span(node),
                            *sel_span,
                            SymbolDetail::Sub {
                                params: vec![ParamInfo {
                                    name: "$val".into(),
                                    default: None,
                                    pass: ParamPass::Positional,
                    key: None, invocant: crate::model::file_analysis::Invocant::No,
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
                        let writer_arm = return_type.clone().map(|t| (crate::model::witnesses::ArgGuard::WRITER, t));
                        self.record_framework_accessor_witness(
                            writer_id,
                            &writer_name,
                            writer_arm,
                            framework,
                            format!("{} `has '{}'` rwp private writer", framework, name),
                        );
                    }

                    // Cross-symbol union for `Member{owner, name}`.
                    // Moo/Moose getter and rw writer share the same
                    // isa-derived return type, so the union is a
                    // single-arm `(Any, Concrete(t))` when an isa
                    // type is known. Without isa, no class-keyed
                    // declaration — name-keyed lookups fall back
                    // through standard inheritance walks.
                    //
                    // The rwp private writer (named `_set_<attr>`)
                    // gets its own per-Symbol union but needs no
                    // class-scoped union (its name doesn't collide
                    // with the getter's).
                    if let Some(t) = return_type.clone() {
                        self.publish_class_accessor_union(getter_id, vec![(crate::model::witnesses::ArgGuard::Any, t)]);
                    }
                }
            }
            FrameworkMode::MojoBase => {
                // The getter returns what the default holds: the default's
                // value, or what a builder sub returns, read at query time.
                // `has parent => undef` means "starts empty, set later" — the
                // attribute is a mutable slot, and `Undef` as a return
                // CONTRACT becomes a lie the moment anyone sets it (D1 would
                // then flag every `$self->parent->…` as a guaranteed die),
                // so the getter reads the default's DEFINED value.
                //
                // The default is the slot's first value, so it is an arm of
                // what the slot holds, beside every write to it; the getter
                // reads the slot.
                let default_value = mojo_default_node.and_then(|n| self.default_value(n));
                let fluent_type = self
                    .current_package
                    .as_ref()
                    .map(|pkg| StatedType::class(pkg.as_str()));
                let framework = "Mojo::Base";

                // Mojo::Base `has` produces getter + setter (two symbols)
                for (name, sel_span) in &attr_names {
                    // Getter: no params, return type from default value (or None)
                    let getter_id = self.add_symbol(
                        name.to_string(),
                        SymKind::Method,
                        node_to_span(node),
                        *sel_span,
                        SymbolDetail::Sub {
                            params: vec![],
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
                    accessor_ids.push((name.to_string(), getter_id));
                    let getter_arm = self.slot_getter_return(name, *sel_span, default_value.clone(), None, &[name.to_string()]);
                    // The default is put there by the first read, not by
                    // `new`, so it is the class's to tell.
                    if let Some(class) = self.current_package.clone() {
                        let slot = name.to_string();
                        let fill = crate::model::witnesses::Fill { key: Some(slot.clone()), slot, otherwise: None };
                        self.declared_fills.push(super::constructors::DeclaredFill { class, fill, field: None });
                    }
                    self.record_framework_accessor_witness(
                        getter_id,
                        name,
                        getter_arm.clone(),
                        framework,
                        format!("Mojo::Base `has '{}'` getter (default-value type)", name),
                    );
                    // Setter: fluent, returns $self for chaining
                    let writer_id = self.add_symbol(
                        name.to_string(),
                        SymKind::Method,
                        node_to_span(node),
                        *sel_span,
                        SymbolDetail::Sub {
                            params: vec![ParamInfo {
                                name: "$val".into(),
                                default: None,
                                pass: ParamPass::Positional,
                    key: None, invocant: crate::model::file_analysis::Invocant::No,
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
                    // Same name+span as the getter — hide so the outline
                    // shows one entry per `has` attribute, not a
                    // reader+writer pair.
                    self.symbols.edit(writer_id, |s| s.presentation.hide_in_outline = true);
                    // Mojo writer: arity ≥ 1 → fluent return
                    // (the invocant). Encode as `Receiver` so the
                    // value-side substitution evaluates to the
                    // call's receiver type at consumption — matches
                    // direct `$obj->name(1)`, coderef-of-method
                    // `\&Class::name; $cb->($obj, 1)`, and
                    // dynamic-method `$obj->$cb(1)` uniformly.
                    let _ = fluent_type; // retained as documentation
                    let writer_arm = Some((
                        crate::model::witnesses::ArgGuard::WRITER,
                        crate::model::witnesses::ReturnExpr::Receiver,
                    ));
                    self.record_framework_accessor_witness(
                        writer_id,
                        name,
                        writer_arm,
                        framework,
                        format!("Mojo::Base `has '{}'` fluent writer (returns invocant)", name),
                    );

                    // Symbol-declarative ReturnExpr for class-keyed
                    // dispatch. A call's `Member{package, name}` chase
                    // substitutes `q.receiver` for `Receiver`, evaluating
                    // to the call's invocant class for fluent return.
                    let writer_arm = (
                        crate::model::witnesses::ArgGuard::WRITER,
                        crate::model::witnesses::ReturnExpr::Receiver,
                    );
                    self.publish_class_accessor_union(
                        getter_id,
                        getter_arm.into_iter().chain(std::iter::once(writer_arm)).collect(),
                    );
                }
            }
        }

        // Synthesize HashKeyDef entries so Foo->new(name => ...) connects to the attribute.
        if let Some(ref pkg) = self.current_package {
            // The projection entity: `has` is hash-backed in every framework
            // this visitor serves, so the InternalKey projection is minted
            // HERE — the repr gate is encoded at the source, not re-derived
            // by consumers (Corinna's field visitor mints no InternalKey).
            for (name, _sel_span) in &attr_names {
                // A respelled key is no projection of the attribute's name.
                let kinds: &[crate::model::file_analysis::AttrProjectionKind] = if ctor_key.is_some() {
                    &[crate::model::file_analysis::AttrProjectionKind::InternalKey]
                } else {
                    &[
                        crate::model::file_analysis::AttrProjectionKind::CtorKey,
                        crate::model::file_analysis::AttrProjectionKind::InternalKey,
                    ]
                };
                for kind in kinds.iter().cloned() {
                    self.attr_projections.push(crate::model::file_analysis::AttrProjection {
                        class: pkg.clone(),
                        attr: name.to_string(),
                        kind,
                    });
                }
            }
            let owner = HashKeyOwner::named_input(self.current_package.clone(), "new");
            if let Some(spelled) = ctor_key {
                // One spelling serves one attribute; it renames apart from it.
                if let (Some((key, span)), [_]) = (spelled, attr_names.as_slice()) {
                    self.add_symbol(key, SymKind::HashKeyDef, node_to_span(node), span, SymbolDetail::HashKeyDef { owner, is_dynamic: false });
                }
                return;
            }
            for (name, sel_span) in &attr_names {
                let key_id = self.add_symbol(
                    name.to_string(),
                    SymKind::HashKeyDef,
                    node_to_span(node),
                    *sel_span,
                    SymbolDetail::HashKeyDef {
                        owner: owner.clone(),
                        is_dynamic: false,
                    },
                );
                if let Some((_, getter_id)) = accessor_ids.iter().find(|(n, _)| **n == **name) {
                    self.pair_co_declared(*getter_id, key_id);
                }
            }
        }
    }

    /// Collect a call's option-tail pairs, regardless of surface form —
    /// `has 'n' => (k => v)` (one nested list) or `has 'n', k => v` (flat
    /// siblings). Owned Vec so the caller can run `&self` classifiers over
    /// each pair without a borrow tangle.
    pub(super) fn has_option_pairs(&self, rest: &[Node<'a>]) -> Vec<(crate::cst::Element<'a>, crate::cst::Element<'a>)> {
        let named: Vec<Node<'a>> = rest
            .iter()
            .copied()
            .filter(|n| n.is_named() && !crate::cst::is_trivia(*n))
            .collect();
        if let [only] = named.as_slice() {
            if crate::cst::is_list_literal(*only) {
                return crate::cst::pairs(*only, self.source);
            }
        }
        crate::cst::pair_items(rest, crate::cst::Spreads::AsElements, self.source)
            .into_iter()
            .filter_map(crate::cst::PairItem::into_pair)
            .collect()
    }

    /// Classify a fat-comma value node into the generic [`plugin::ValueShape`]
    /// — no DSL vocabulary, just the syntactic shape. The plugin maps
    /// `(keyword, shape)` to behavior.
    pub(super) fn classify_value_shape(&self, node: Node<'a>) -> plugin::ValueShape {
        let other = || plugin::ValueShape::Other(node.kind().to_string());
        match node.kind_of() {
            Kind::Number => plugin::ValueShape::Num(
                node.utf8_text(self.source).unwrap_or("").to_string(),
            ),
            Kind::StringLiteral | Kind::InterpolatedStringLiteral | Kind::AutoquotedBareword => match self.arg_text(node) {
                Some(text) => plugin::ValueShape::Str(text),
                None => other(),
            },
            Kind::Bareword => KnownText::word(node, self.source)
                .map_or_else(other, plugin::ValueShape::Str),
            Kind::AnonymousHashExpression => {
                // Pair-walk by POSITION (`cst::pairs` — separator-
                // agnostic, per the fat-comma rule). Flattening to a token
                // list first loses alignment the moment a value is not a
                // string: the value contributes nothing, the next key slides
                // into its slot, and every following pair is silently
                // mis-paired. `handles => { inc => ['add', 1], dec =>
                // 'remove' }` lost `dec` entirely AND bound `inc` to it.
                //
                // An arrayref VALUE contributes its first string element:
                // that is Sub::HandlesVia's curried-delegation shape
                // (`local => [remote, @curried_args]`), which names its
                // remote method there.
                let mut pairs = Vec::new();
                for (k, v) in crate::cst::pairs(node, self.source) {
                    let Some(key) = self.extract_element_string(&k) else { continue };
                    let val = self.extract_element_string(&v).or_else(|| {
                        let v = v.node();
                        (v.is(Kind::AnonymousArrayExpression))
                            .then(|| self.extract_string_list(v).into_iter().next())
                            .flatten()
                            .map(|(s, _)| s)
                    });
                    if let Some(val) = val {
                        pairs.push((key, val));
                    }
                }
                plugin::ValueShape::HashPairs(pairs)
            }
            Kind::AnonymousArrayExpression => {
                plugin::ValueShape::ArrayItems(
                    self.extract_string_list(node).into_iter().map(|(s, _)| s).collect(),
                )
            }
            _ => other(),
        }
    }

    /// Extract a string from a bareword or string-literal node.
    pub(super) fn extract_node_string(&self, node: Node<'a>) -> Option<KnownText> {
        match node.kind_of() {
            Kind::StringLiteral | Kind::InterpolatedStringLiteral => self.arg_text(node).filter(|t| !t.is_empty()),
            _ => KnownText::word(node, self.source),
        }
    }

    /// A pair element's string: a `qw` word's text, or what
    /// [`Self::extract_node_string`] reads from a node.
    pub(super) fn extract_element_string(&self, element: &crate::cst::Element<'a>) -> Option<KnownText> {
        match element {
            crate::cst::Element::Node(n) => self.extract_node_string(*n),
            crate::cst::Element::Word { text, .. } => Some(text.clone()),
        }
    }

    /// The names a pair element lists: a `qw` word is one, a node lists
    /// what [`Self::extract_string_names`] reads from it.
    pub(super) fn extract_element_names(&self, element: &crate::cst::Element<'a>) -> Vec<String> {
        match element {
            crate::cst::Element::Node(n) => self.extract_string_names(*n),
            crate::cst::Element::Word { text, .. } => vec![text.to_string()],
        }
    }

    /// Extract arguments from `use Mojo::Base ...` including barewords like -strict, -base.
    /// Put `pkg` into Mojo::Base mode (accessor synthesis via `has`) and wire
    /// `parents` into `package_parents` so the universal Mojo::Base methods
    /// (`tap`/`attr`/`new`) resolve through inheritance. Shared by the literal
    /// `use Mojo::Base ...` arm and the generic `use X -base` arm. Answers
    /// the keywords it installs: `(module, package, keywords)`.
    pub(super) fn apply_mojo_base_mode(&mut self, pkg: String, parents: Vec<String>, node: Option<Node<'a>>) -> (String, String, Vec<String>) {
        self.framework_modes.insert(pkg.clone(), FrameworkMode::MojoBase);
        self.constructor_runners.insert(pkg.clone(), "Mojo::Base".to_string());
        let installed = ("Mojo::Base".to_string(), pkg.clone(), vec!["has".to_string()]);
        if parents.is_empty() { return installed; }
        if let Some(node) = node {
            let parent_set: std::collections::HashSet<&str> =
                parents.iter().map(|s| s.as_str()).collect();
            self.emit_refs_for_strings(node, &parent_set, RefKind::PackageRef, None);
        }
        self.package_parents.extend(pkg, parents);
        installed
    }

    /// The `use Mojo::Base ...` args as strings: `-base`/`-strict` flags
    /// (autoquoted barewords) and parent names, through the DSL-arg list
    /// walk so `-base, -strict` (one `list_expression`) and folded
    /// constants read the same as a lone flag. The module itself is a
    /// `package` node, which the walk never strings.
    pub(super) fn extract_mojo_base_args(&self, node: Node<'a>) -> Vec<String> {
        let Some(list) = crate::cst::argument_list(node) else { return vec![] };
        let args: Vec<String> = self.extract_arg_name_list(list).into_iter().map(|(s, _)| s.into()).collect();
        if args.is_empty() {
            // Fallback to standard extraction
            let (standard, _) = self.extract_use_import_list(node);
            return standard.into_iter().map(|(text, _)| text.into()).collect();
        }
        args
    }

    pub(super) fn extract_array_attr_names(&self, node: Node<'a>, names: &mut Vec<(KnownText, Span)>) {
        // Handle bare qw() node directly (e.g. as method arg)
        if node.is(Kind::QuotedWordList) {
            self.extract_qw_word_spans(node, names);
            return;
        }
        // `has \@attrs` names what the array holds.
        let array = node.is(Kind::RefgenExpression).then(|| crate::cst::nth_element(node, 0)).flatten();
        names.extend(self.extract_string_list(array.unwrap_or(node)));
    }

    // ---- Runtime exporter modeling ----
    //
    // Static analysis can't run an exporter's import(), so we model the
    // declarative *setup* shapes: the names a package registers as exports
    // map to same-named subs defined in the package. We feed the discovered
    // names into `export_ok` — the existing `@EXPORT_OK` plumbing then drives
    // goto-def (`resolve_imported_function` → same-named sub), cross-file
    // `refs_to` (the consumer's `use X 'name'` FunctionCall ref pins to X;
    // the def is a `Sub { package: X }` symbol), and diagnostic suppression
    // (`find_exporters`). Generators (`exports => { a => \&gen }`) are
    // best-effort: the name resolves to a same-named sub if one exists,
    // otherwise goto-def stops at the `use` line. Conditional/dynamic
    // exports built at runtime are unmodeled.

    /// Walk a pair list, invoking `f(key_string, value)` for each
    /// positional `key, value` pair. The single pair scanner — every "find the
    /// value after a key" caller routes here. The separator is irrelevant: `=>`
    /// is a comma that autoquotes a bareword LHS, so `a => 1` and `'a', 1` are
    /// the same flat sequence (elem[2k]→key, elem[2k+1]→value). Accepts a bare
    /// `list_expression` / `parenthesized_expression` or an
    /// `anonymous_hash_expression` (its inner list is unwrapped). Keys are
    /// barewords, autoquoted barewords (`-setup`), strings, or `qw` words; the
    /// inter-token commas / `=>` are skipped positionally. Stops early when
    /// `f` returns `false`.
    pub(super) fn for_each_pair_in_list<F>(&self, container: Node<'a>, mut f: F)
    where
        F: FnMut(&str, crate::cst::Element<'a>) -> bool,
    {
        for (key, val) in crate::cst::pairs(container, self.source) {
            if let Some(key) = self.extract_element_string(&key) {
                if !f(&key, val) {
                    return;
                }
            }
        }
    }

    /// Find the value following a `key` in a list-like container. Thin
    /// single-key lookup over `for_each_pair_in_list`. Pairs positionally —
    /// works for both `key => value` and the plain-comma `'key', value`.
    pub(super) fn value_after_key(&self, container: Node<'a>, key: &str) -> Option<crate::cst::Element<'a>> {
        let mut found = None;
        self.for_each_pair_in_list(container, |k, v| {
            if k == key {
                found = Some(v);
                false
            } else {
                true
            }
        });
        found
    }

    /// `use Sub::Exporter -setup => { exports => [...], groups => {...} }` —
    /// fold the `exports` and `groups` member names into the export surface
    /// and record per-member sites so the post-walk pass refs the ones that
    /// name a local sub. Also accepts a bare `exports => [...]` at the top of
    /// the use args (the common minimal form).
    pub(super) fn detect_sub_exporter_use(&mut self, use_node: Node<'a>) {
        // The args are the use statement's list child, bare or parenthesized.
        let args = (0..use_node.named_child_count())
            .filter_map(|i| use_node.named_child(i))
            .find(|c| crate::cst::is_list_literal(*c));
        let Some(args) = args else { return; };
        // A config is a hash or a list: a `qw` word is neither.
        let setup = self.value_after_key(args, "-setup").and_then(|v| v.as_node());
        // `-setup => { exports => [...] }` or top-level `exports => [...]`.
        let config = setup.unwrap_or(args);
        self.fold_sub_exporter_config(config);
    }

    /// Fold a Sub::Exporter config (the `{ exports => ..., groups => ... }`
    /// hashref, or the bare top-level use args) into the export surface.
    /// `exports` members are the public export names; `groups` member arrays
    /// list what each named group brings, and an importer asks for a group the
    /// way it asks for an `%EXPORT_TAGS` tag (`-group`, `:group`), so a group is
    /// one. Records per-member sites for the post-walk ref pass.
    pub(super) fn fold_sub_exporter_config(&mut self, config: Node<'a>) {
        if let Some(list) = self.value_after_key(config, "exports").and_then(|v| v.as_node()) {
            let members = self.sub_exporter_member_sites(list);
            self.record_sub_exporter_members(members);
        }
        let mut groups: Vec<(String, Node<'a>)> = Vec::new();
        if let Some(list) = self.value_after_key(config, "groups").and_then(|v| v.as_node()) {
            self.for_each_pair_in_list(list, |group, members| {
                groups.extend(members.as_node().map(|node| (group.to_string(), node)));
                true
            });
        }
        for (group, node) in &groups {
            let members = self.sub_exporter_member_sites(*node);
            let names: Vec<KnownText> = members.iter().map(|(name, _)| name.clone()).collect();
            self.add_tag(group, &names);
            self.record_sub_exporter_members(members);
        }
        // Every config has an `all` group; it brings each export unless the
        // config says otherwise.
        if groups.iter().all(|(group, _)| group != "all") {
            self.export_tag_takes.push(("all".to_string(), super::name_lists::TagTakes::List(super::name_lists::ExportList::Optional)));
        }
    }

    /// Feed Sub::Exporter member `(name, span)` pairs into the export surface
    /// (`export_ok`) and queue per-member sites for the ref pass.
    pub(super) fn record_sub_exporter_members(&mut self, members: Vec<(KnownText, Span)>) {
        let pkg = self.current_package.clone();
        self.record_runtime_exports(super::name_lists::as_exported(members.iter().map(|(name, _)| name.clone())));
        for (name, span) in members {
            self.note_export_member(name.into(), span, pkg.clone());
        }
    }

    /// Collect `(name, span)` for every exported member under a Sub::Exporter
    /// `exports` / `groups`-member value. The value is either an arrayref
    /// (`[ qw(foo bar), baz => \&_gen ]`) or a hashref of name→generator pairs
    /// (`{ name => \&gen }`). The NAME is the export in every case — the
    /// generator coderef / sub body is opaque. `quoted_word_list`, string
    /// literals, and barewords are names directly (unlike `extract_string_list`
    /// we do NOT gate barewords on constant resolution — an export name written
    /// bare is a literal name, not a folded constant). Fat-comma generator
    /// values (`\&gen`, `sub {...}`, `undef`) are skipped: only their keys are
    /// exports. Recurses into nested list/array nodes.
    pub(super) fn sub_exporter_member_sites(&self, node: Node<'a>) -> Vec<(KnownText, Span)> {
        let mut out = Vec::new();
        self.collect_sub_exporter_members(node, &mut out);
        out
    }

    pub(super) fn collect_sub_exporter_members(&self, node: Node<'a>, out: &mut Vec<(KnownText, Span)>) {
        match (crate::cst::literal_shape(node), node.kind_of()) {
            (Some(LiteralShape::Qw), _) => self.extract_qw_word_spans(node, out),
            (Some(LiteralShape::Str), _) => {
                if let Some(value) = crate::cst::string_value(node, self.source) {
                    out.push(value);
                }
            }
            (None, Kind::Bareword | Kind::AutoquotedBareword) => {
                out.extend(KnownText::word(node, self.source).map(|word| (word, node_to_span(node))));
            }
            (Some(LiteralShape::HashRef), _) => {
                // Generator hashref: keys are export names, values opaque.
                self.collect_sub_exporter_hash_keys(node, out);
            }
            (Some(LiteralShape::List | LiteralShape::ArrayRef), _) => {
                self.collect_sub_exporter_list_members(node, out);
            }
            _ => {}
        }
    }

    /// Generator-hashref keys (`{ name => \&gen }`) → `(name, key-span)`. The
    /// key token carries the right span for a member ref; the value is opaque.
    pub(super) fn collect_sub_exporter_hash_keys(&self, node: Node<'a>, out: &mut Vec<(KnownText, Span)>) {
        let mut children: Vec<Node<'a>> = Vec::new();
        crate::cst::flatten_list(crate::cst::literal_body(node), &mut children);
        let mut i = 0;
        while i < children.len() {
            let k = children[i];
            i += 1;
            if !k.is_named() {
                continue;
            }
            if let Some((name, span)) = self.sub_exporter_name_token(k) {
                out.push((name, span));
            }
            // Skip past this key's value to the next key.
            while let Some(c) = children.get(i) {
                if c.is_named() {
                    i += 1;
                    break;
                }
                i += 1;
            }
        }
    }

    /// Walk a Sub::Exporter array/list, treating `name => <opaque>` fat-comma
    /// pairs by keeping the key and skipping the value, and bare `qw()` /
    /// string / bareword entries as standalone names.
    pub(super) fn collect_sub_exporter_list_members(&self, list: Node<'a>, out: &mut Vec<(KnownText, Span)>) {
        let children = crate::cst::children_without_trivia(list);
        let mut i = 0;
        while i < children.len() {
            let c = children[i];
            if !c.is_named() {
                i += 1;
                continue;
            }
            match crate::cst::literal_shape(c) {
                Some(LiteralShape::List | LiteralShape::ArrayRef) => {
                    self.collect_sub_exporter_list_members(c, out);
                    i += 1;
                    continue;
                }
                Some(LiteralShape::Qw) => {
                    self.extract_qw_word_spans(c, out);
                    i += 1;
                    continue;
                }
                _ => {}
            }
            if let Some((name, span)) = self.sub_exporter_name_token(c) {
                // Look ahead for a fat-comma generator value to skip.
                let mut j = i + 1;
                let next_named = loop {
                    match children.get(j) {
                        Some(n) if n.is_named() => break Some(*n),
                        Some(_) => j += 1,
                        None => break None,
                    }
                };
                out.push((name, span));
                if let Some(nv) = next_named {
                    if matches!(
                        nv.kind_of(),
                        Kind::RefgenExpression
                            | Kind::AnonymousSubroutineExpression
                            | Kind::AnonymousMethodExpression
                            | Kind::UndefExpression
                            | Kind::AnonymousHashExpression
                            | Kind::Scalar
                    ) {
                        i = j + 1;
                        continue;
                    }
                }
            }
            i += 1;
        }
    }

    /// A standalone export-name token (bareword / autoquoted bareword / string
    /// literal) → its literal name + span. Barewords are NOT constant-folded:
    /// an export name written bare is a literal name.
    pub(super) fn sub_exporter_name_token(&self, node: Node<'a>) -> Option<(KnownText, Span)> {
        match node.kind_of() {
            Kind::Bareword | Kind::AutoquotedBareword => KnownText::word(node, self.source).map(|word| (word, node_to_span(node))),
            Kind::StringLiteral | Kind::InterpolatedStringLiteral => crate::cst::string_value(node, self.source),
            _ => None,
        }
    }

    /// `Moose::Exporter->setup_import_methods(with_meta => [...], as_is => [...])`
    /// or `Sub::Exporter::setup_exporter({ exports => [...] })`. `args` is the
    /// call's argument node. Pull names from the export-bearing keys.
    pub(super) fn detect_exporter_setup_call(&mut self, callee: &str, args: Node<'a>) {
        match callee {
            "setup_import_methods" => {
                // Moose::Exporter: with_meta + as_is are exported names.
                let mut names = Vec::new();
                for key in ["with_meta", "as_is"] {
                    if let Some(list) = self.value_after_key(args, key) {
                        names.extend(self.extract_element_names(&list));
                    }
                }
                self.record_runtime_exports(names);
                // Form 3: `also => [ 'Moose', ... ]` re-exports each named
                // module's surface. The value is a literal module-name list
                // (string/bareword elements); each is a re-export edge. The
                // Exporter::Tiny equivalent uses the same `also =>` key shape,
                // so recognizing by the key (not a module allowlist, rule #10)
                // covers both.
                if let Some(list) = self.value_after_key(args, "also") {
                    for module in self.extract_element_names(&list) {
                        self.record_reexport_edge(&module);
                    }
                }
            }
            "setup_exporter" => {
                // Sub::Exporter::setup_exporter({ exports => [...], groups => {...} }).
                // The config hashref is the first positional; fold it the same
                // as the `-setup` use form so exports + groups + member refs
                // ride one path.
                let config = crate::cst::nth_element(args, 0)
                    .filter(|c| c.is(Kind::AnonymousHashExpression))
                    .unwrap_or(args);
                self.fold_sub_exporter_config(config);
            }
            "add_type" => {
                // Type::Library / Exporter::Tiny: __PACKAGE__->add_type({ name => 'X' })
                // registers `X` as an exported constant sub. Bare-name form
                // `add_type(Foo => ...)` / `add_type('Foo')` also seen.
                if let Some(name) = self.value_after_key(args, "name") {
                    self.record_runtime_exports(self.extract_element_names(&name));
                } else if let Some(first) = crate::cst::nth_element(args, 0) {
                    // `add_type Foo, ...` — first positional is the name.
                    if matches!(first.kind_of(), Kind::StringLiteral | Kind::InterpolatedStringLiteral | Kind::Bareword | Kind::AutoquotedBareword) {
                        self.record_runtime_exports(self.extract_string_names(first));
                    }
                }
            }
            _ => {}
        }
    }

}

/// Walk a constraint constructor's parameters, flattening the `[...]`
/// arrayref, building one `ConstraintParam` per element through `leaf`.
///
/// Generic over the leaf resolver because the same shape arrives two ways. A
/// constructor written in the file is a node whose type the bag knows; one
/// written as a STRING (`isa => 'Maybe[Int]'`) is re-parsed, and a re-parsed
/// tree's spans live in the string's own coordinate space — emitting
/// `Expr(span)` witnesses from it would collide with this file's own
/// attachments. One walk, one fold, two resolvers.
/// The parameter nodes of a constraint constructor, arrayref flattened.
fn constraint_param_nodes<'a>(call_node: Node<'a>) -> Vec<Node<'a>> {
    let mut out = Vec::new();
    let Some(args) = call_node.field(Field::Arguments) else { return out };
    // `Name[A, B]` passes one array of its params; a list of them is
    // spliced wherever it sits.
    let mut push = |n: Node<'a>| match n.is(Kind::ListExpression) {
        true => out.extend(n.elements()),
        false => out.push(n),
    };
    match args.is(Kind::AnonymousArrayExpression) {
        true => args.elements().for_each(&mut push),
        false => args.elements().for_each(|child| match child.is(Kind::AnonymousArrayExpression) {
            true => child.elements().for_each(&mut push),
            false => push(child),
        }),
    }
    out
}

/// The constructor a re-parsed constraint string is: `Name[…]` and nothing
/// beside it. A union (`HashRef[X]|ArrayRef[X]`) parses as one call whose
/// argument is the rest of the string, and is no one constructor's.
fn constraint_call(root: Node<'_>) -> Option<Node<'_>> {
    let mut n = root;
    loop {
        match n.kind_of() {
            Kind::AmbiguousFunctionCallExpression | Kind::FunctionCallExpression => {
                return n.field(Field::Arguments).is_some_and(|a| a.is(Kind::AnonymousArrayExpression)).then_some(n);
            }
            _ => {
                let mut inner = n.elements();
                n = inner.next()?;
                if inner.next().is_some() {
                    return None;
                }
            }
        }
    }
}

/// Where a constraint spelling came from.
#[derive(Clone, Copy)]
pub(super) enum Spelled {
    /// A re-parsed `isa` string: Moose's type grammar.
    InString,
    /// An expression written in this file.
    Written,
}

/// The text of a tree that is exactly one bare identifier, else `None`.
fn bare_identifier_text(root: Node<'_>, src: &[u8]) -> Option<String> {
    let mut n = root;
    loop {
        match n.kind_of() {
            // A qualified name (`My::Class`) is a plain `bareword` in this
            // grammar; `function` is the callee position of a constructor.
            // A union (`Str|Undef`) parses as a `binary_expression` and
            // therefore declines, which is the point.
            Kind::Bareword | Kind::Function => return n.utf8_text(src).ok().map(|t| t.to_string()),
            _ if n.named_child_count() == 1 => n = n.named_child(0)?,
            _ => return None,
        }
    }
}

impl<'a> Builder<'a> {
    /// The type an `isa` value constrains its attribute to, whichever
    /// spelling was used.
    ///
    /// Both spellings share the vocabulary, the fold and the parameter walk,
    /// and differ only in how a leaf name resolves: a node in this file asks
    /// the bag, a re-parsed string asks the plugin vocabulary directly.
    pub(super) fn isa_type_of(
        &mut self,
        node: Node<'a>,
        mode: FrameworkMode,
    ) -> Option<crate::model::witnesses::ReturnExpr> {
        use crate::model::witnesses::{ReturnExpr, WitnessAttachment};
        if let Some(t) = self.isa_spelled(node, mode) {
            return Some(t.into());
        }
        if self.extract_node_string(node).is_some() || self.fold_constraint(node, self.source, Spelled::Written).is_some() {
            // The vocabulary owns it and it constrains nothing expressible.
            return None;
        }
        // A value written in the file that is not a constraint spelling
        // (`isa => $Num`, `isa => $Person->plus_constructors(...)`): what it
        // constrains is read from its value at query time.
        self.emit_expr_witness(node);
        Some(ReturnExpr::Constrained(Box::new(ReturnExpr::Of(WitnessAttachment::Expr(node_to_span(node))))))
    }

    /// The type an `isa` value's SPELLING constrains its attribute to: a
    /// string in Moose's type grammar, or a constraint constructor written
    /// in the file. Nothing is typed; a value that is not a spelling has no
    /// answer here.
    pub(super) fn isa_spelled(&mut self, node: Node<'a>, mode: FrameworkMode) -> Option<StatedType> {
        // A string is Moose's type grammar, which is Perl-parsable — so parse
        // it rather than pattern-matching brackets. `Maybe[Int]`,
        // `InstanceOf['Foo']` and `ArrayRef[Str]` all yield the shapes the
        // source path already walks.
        if let Some(text) = self.extract_node_string(node) {
            return self.isa_type_of_string(&text, mode);
        }
        self.fold_constraint(node, self.source, Spelled::Written)?.constrained_inner()
    }

    fn isa_type_of_string(&mut self, text: &str, mode: FrameworkMode) -> Option<StatedType> {
        let tree = super::with_fragment_parser(|p| p.parse(text, None))?;
        let src = text.as_bytes();
        let root = tree.root_node();

        if let Some(c) = self.fold_constraint(root, src, Spelled::InString) {
            return c.constrained_inner();
        }

        // The vocabulary declined. Moose reads an unknown type string as a
        // class name — but only a name that could BE one. Requiring the tree
        // to be a bare identifier is what a length heuristic used to stand
        // in for: it kept `Str`/`Int` out by being short, and let `Object`,
        // `Item` and `Defined` through as classes that do not exist. A union
        // or a parameterized spelling now declines instead of becoming a
        // class called `Str|Undef`.
        if mode.unknown_isa_string_names_class() && bare_identifier_text(root, src).is_some() {
            return Some(StatedType::class(text));
        }
        None
    }

    /// Fold a constraint spelling to its constraint VALUE, from syntax
    /// alone: a string param contributes its content, a nested constructor
    /// recurses through the plugin's vocabulary, and anything else (a
    /// variable holding a constraint, a method call) folds to nothing, so the
    /// plugin reads that param as unknown. `None` means the vocabulary does
    /// not own the name — which is what lets Moose read it as a class.
    pub(super) fn fold_constraint(&mut self, node: Node<'_>, src: &[u8], from: Spelled) -> Option<StatedType> {
        if let Some(name) = bare_identifier_text(node, src) {
            let name = self.owned_constraint_name(name, node.start_position(), from)?;
            return self.plugins.type_constraint_inner(&name, &[]);
        }
        let call = match from {
            Spelled::InString => constraint_call(node)?,
            Spelled::Written => Some(node)
                .filter(|n| matches!(n.kind_of(), Kind::AmbiguousFunctionCallExpression | Kind::FunctionCallExpression))?,
        };
        let name = call.field(Field::Function)?.utf8_text(src).ok()?.to_string();
        let name = self.owned_constraint_name(name, call.start_position(), from)?;
        let params: Vec<plugin::ConstraintParam> = constraint_param_nodes(call)
            .into_iter()
            .map(|el| match crate::cst::string_content_text(el, src).or_else(|| KnownText::word(el, src).filter(|_| el.is(Kind::AutoquotedBareword))) {
                Some(string) => plugin::ConstraintParam { string: Some(string), ty: None },
                None => plugin::ConstraintParam { string: None, ty: self.fold_constraint(el, src, from) },
            })
            .collect();
        self.plugins.type_constraint_inner(&name, &params)
    }

    /// The name a constraint spelling asks the vocabulary under. A string is
    /// Moose's type grammar and names the vocabulary directly; a name written
    /// in this file is a constructor only where the file imports it.
    fn owned_constraint_name(&self, name: String, at: tree_sitter::Point, from: Spelled) -> Option<String> {
        match from {
            Spelled::InString => Some(name),
            Spelled::Written => {
                let bare = super::arity::bare_name(&name).to_string();
                (self.type_constraint_names.contains(&bare) && self.constraint_name_imported(&bare, at)).then_some(bare)
            }
        }
    }
}
