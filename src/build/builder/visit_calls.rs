//! Variable-ref and function-call visitors plus runtime exporter
//! modeling (`push @EXPORT*`, glob installs, eval-replacement refs).

use super::*;
use crate::cst::LiteralShape;

/// What a write of a whole array or hash puts in it.
pub(super) enum Assigned<'a> {
    Nothing,
    /// The list `Expr` of this node gives, as the target's sigil reads it.
    Values(Node<'a>),
    /// Values the file does not follow.
    Unseen,
}

impl<'a> Builder<'a> {
    pub(super) fn visit_var_ref(&mut self, node: Node<'a>) {
        // Skip if parent is a variable_declaration (handled by visit_variable_decl)
        if let Some(parent) = self.syntax.parent(node) {
            if parent.is(Kind::VariableDeclaration) { return; }
            // A signature parameter's own variable is its declaration; its
            // default is an ordinary read.
            if matches!(parent.kind_of(), Kind::MandatoryParameter | Kind::OptionalParameter | Kind::SlurpyParameter)
                && parent.field(Field::Default) != Some(node)
            {
                return;
            }
        }

        // A symbolic reference to a constant name (`${"abel"}`, or `${$n}`
        // with `$n` folded) is the package variable it names — never a
        // lexical — so its ref is spelled qualified. The block is still
        // visited below for the refs inside it.
        let access = self.determine_access(node);
        let sigil = match node.kind_of() {
            Kind::Scalar => Some(crate::model::conventions::Sigil::Scalar),
            Kind::Array => Some(crate::model::conventions::Sigil::Array),
            Kind::Hash => Some(crate::model::conventions::Sigil::Hash),
            _ => None,
        };
        for (name, span, folded_from) in sigil.map(|s| self.symbolic_variables(node, s)).unwrap_or_default() {
            let idx = self.refs.len();
            self.add_ref_in(node, RefKind::Variable, span, name, access);
            self.refs[idx].folded_from = folded_from;
        }

        // Check for block-based dereference: @{expr}, %{expr}, &{expr}
        // In tree-sitter-perl these parse as array/hash/function with a varname
        // child containing a block. The block holds the real expressions.
        // Don't record a variable ref for the outer — just recurse into the block.
        if self.is_block_deref(node) {
            // Recurse into the block to visit inner expressions
            for i in 0..node.child_count() {
                if let Some(child) = node.child(i) {
                    if child.is(Kind::Varname) {
                        for j in 0..child.child_count() {
                            if let Some(gc) = child.child(j) {
                                if gc.is(Kind::Block) {
                                    self.queue_children(gc);
                                    return;
                                }
                            }
                        }
                    }
                }
            }
            return;
        }

        // Interpolation deref: `${ EXPR }` inside a string or regex
        // parses as `scalar > block` directly — no varname wrapper, so
        // `is_block_deref` doesn't claim it. The block holds real code
        // (`"_${\ $self->filetype }_"` carries a method call); visit it
        // so its refs land, and emit nothing for the outer node — its
        // text isn't a variable name.
        for i in 0..node.child_count() {
            if let Some(child) = node.child(i) {
                if child.is(Kind::Block) {
                    self.queue_children(child);
                    return;
                }
            }
        }

        // Sigil-deref of a scalar: `%$x` / `@$x` / `$$x` parses as the outer
        // sigil node (hash/array/scalar) whose varname child wraps an inner
        // `scalar` node naming the dereferenced variable. The inner scalar is
        // the renamable/highlightable token (rule #7) — emit its Variable ref
        // and stop, since the outer node's own text (`%$x`) isn't a variable
        // name. Block-derefs (`%{...}`) are handled above.
        if let Some(inner) = self.sigil_deref_inner_scalar(node) {
            self.queue_node(inner);
            return;
        }

        // `${name}` IS `$name`: key the ref on the canonical spelling and
        // anchor it on the bare name token, so rename rewrites inside the
        // braces and a string's `"${name}s"` keeps them.
        let spelled = match crate::cst::braced_varname(node) {
            Some(vn) => crate::cst::canonical_var_name(node, self.source)
                .zip(vn.utf8_text(self.source).ok())
                .map(|(name, bare)| (name, crate::cst::fq_tail_span(vn, bare))),
            None => node
                .utf8_text(self.source)
                .ok()
                .map(|text| (text.to_string(), fq_tail_span(node, text))),
        };
        if let Some((text, ref_span)) = spelled {
            let text = text.as_str();
            let access = self.determine_access(node);
            // A scalar READ anywhere but an element-access base hands the
            // reference to code that may mutate the referent (call arg,
            // alias, invocant). An escape IS an unknown-key write:
            // record it as an open-switching KeyWrite at the escape span,
            // and the mutation-extension pass widens the shape from that
            // point on — temporal, so reads BEFORE the first escape keep
            // their closed shape. One site per variable suffices
            // (`first_escape_of`: one per scope it opens).
            // A deref reads or edits the referent where it stands: the
            // reference escapes only when the deref is itself taken a
            // reference of (`\@$r`).
            let derefs_in_place = crate::cst::deref_of(self.syntax, node)
                .is_some_and(|d| !self.syntax.parent(d).is_some_and(|p| p.is(Kind::RefgenExpression)));
            // A deref that flattens copies the referent's values out
            // (`for (@$rows)`), each to a second name.
            if let Some(tail) = crate::cst::deref_of(self.syntax, node)
                .filter(|d| !self.syntax.parent(*d).is_some_and(|p| p.is(Kind::RefgenExpression)))
                .and_then(|d| self.deref_copies(d))
            {
                let mut hops = tail.into_iter();
                if let Some(key) = hops.next() {
                    self.record_copy_out(text.to_string(), key, hops.collect(), super::extract::Handed::read(node));
                }
            }
            // A returned owned lexical is moved, not shared (`moves_out`).
            if access == AccessKind::Read
                && text.starts_with('$')
                && !crate::cst::is_element_access_base(self.syntax, node)
                && !derefs_in_place
            {
                self.hand_on_scalar(text, super::extract::Handed::read(node));
            }
            // Write with the variable itself as assignment target =
            // reassignment. An element write (`$v->{k} = …`, where this
            // scalar is the access base and the Write came from the
            // grandparent rule) is a shape mutation instead — modeled by
            // the mutation-extension pass, not a trust break.
            let reassigns = access == AccessKind::Write
                && (text.starts_with('$') || text.starts_with('%'))
                && !crate::cst::is_element_access_base(self.syntax, node);
            // Hashes and arrays escape only by reference-taking (`\%h`,
            // `\@a`): a bare `%h` in a call or list FLATTENS TO COPIES — the
            // callee can't add keys to the original, so it's not an
            // escape (unlike a scalar, whose value IS the shared ref).
            // Read whole, an array or hash copies each value out
            // (`for (@rows)`, `my ($a) = @rows`, `values %h`).
            if (text.starts_with('%') || text.starts_with('@'))
                && access == AccessKind::Read
                && !self.syntax.parent(node).is_some_and(|p| p.is(Kind::RefgenExpression))
                && !crate::cst::is_element_access_base(self.syntax, node)
                && self.copies_values_out(node)
            {
                let each = match text.starts_with('@') {
                    true => crate::model::file_analysis::WriteKey::AnyIndex,
                    false => crate::model::file_analysis::WriteKey::AnyKey,
                };
                self.record_copy_out(text.to_string(), each, vec![crate::model::file_analysis::WriteKey::Unknown], super::extract::Handed::read(node));
            }
            if (text.starts_with('%') || text.starts_with('@'))
                && self.syntax.parent(node).is_some_and(|p| p.is(Kind::RefgenExpression))
            {
                let binding = self.binding_key_here(text, node.start_position());
                if !self.moves_out(&binding, node) && self.first_escape_of(binding, node) {
                    self.record_escape_write(text.to_string(), node);
                }
            }
            // Fully-qualified read (`$Foo::Bar::x`): the span is the bare
            // tail (rule #7) so rename rewrites only `x` and the qualifier
            // survives, mirroring the FQ-call narrowing. The full
            // `target_name` keeps the path; `qualified_var_target()` decodes
            // `(pkg, sigil+basename)` for cross-package resolution.
            // `$Foo::Bar::x`: the qualifier names a package. Minted before
            // the variable's ref, whose index the lines below record.
            if crate::cst::braced_varname(node).is_none() {
                if let Ok(raw) = node.utf8_text(self.source) {
                    self.add_qualifier_ref(node, raw);
                }
            }
            self.record_call_out_write(text, super::extract::Handed::read(node), |b| b.binding_key_here(text, node.start_position()));
            if reassigns {
                self.reassigning_refs.push(self.refs.len());
            }
            let idx = self.refs.len();
            self.add_ref_in(node, RefKind::Variable, ref_span, text.to_string(), access);
            // The operand of a value call (`$f->(k => 1)`) is what the call
            // reaches its callee through.
            if let Some(call) = self.syntax.parent(node).filter(|p| p.is(Kind::CoderefCallExpression)) {
                if let (Some(args), true) = (call.field(Field::Arguments), crate::cst::NodeExt::elements(&call).next() == Some(node)) {
                    self.pending_value_call_keys.push((args, idx));
                }
            }
        }
    }

    /// The variables a symbolic reference names when its name is a constant:
    /// `(qualified name, ref span, rename source)` per value, the same shape
    /// as a const-folded method call. A string literal is its own rewrite
    /// site. A folded `$n` is not: its ref sits on the `$n` token, which
    /// rename skips, and a single-literal fold carries the literal as
    /// `folded_from` for rename to rewrite instead. Unqualified names belong
    /// to the package in force, as Perl resolves them.
    fn symbolic_variables(&self, node: Node<'a>, sigil: crate::model::conventions::Sigil) -> Vec<(String, Span, Option<Span>)> {
        use crate::model::conventions::{
            is_special_variable, qualify_var, split_qualified, PERL_SPELLINGS,
        };
        let Some(expr) = crate::cst::deref_operand_expr(node) else {
            return Vec::new();
        };
        let (names, span, folded_from) = match expr.kind_of() {
            Kind::Scalar => {
                let Some(var) = crate::cst::canonical_var_name(expr, self.source) else { return Vec::new() };
                let Some(values) = self.resolve_constant_strings(&var, expr) else { return Vec::new() };
                let source = (values.len() == 1)
                    .then(|| self.constant_string_source(&var, expr))
                    .flatten();
                (values, node_to_span(expr), source)
            }
            _ => match crate::cst::plain_string_literal_text(expr, self.source) {
                Some(value) => (vec![value], crate::cst::string_content_span(expr), None),
                None => return Vec::new(),
            },
        };
        names
            .into_iter()
            .filter_map(|name| {
                let (pkg, base) = split_qualified(&name, &PERL_SPELLINGS);
                if base.is_empty()
                    || !base.chars().all(|c| c.is_alphanumeric() || c == '_')
                    || is_special_variable(&format!("{}{base}", sigil.char()))
                {
                    return None;
                }
                let pkg = match pkg {
                    Some(pkg) => PERL_SPELLINGS.qualifier_package(pkg),
                    None => self.current_package.as_deref().unwrap_or_else(|| PERL_SPELLINGS.qualifier_package("")),
                };
                Some((qualify_var(sigil.char(), pkg, base, &PERL_SPELLINGS), span, folded_from))
            })
            .collect()
    }

    /// Sigil-deref of a scalar (`%$x` / `@$x` / `$$x`): the outer sigil node
    /// (hash/array/scalar) wraps `(varname (scalar (varname)))`. Returns the
    /// inner `scalar` node — the dereferenced variable — so its own Variable
    /// ref is emitted. Excludes the plain non-deref case (a `scalar` whose
    /// varname holds only a leaf varname) and block-derefs (handled separately).
    pub(super) fn sigil_deref_inner_scalar(&self, node: Node<'a>) -> Option<Node<'a>> {
        if !matches!(node.kind_of(), Kind::Scalar | Kind::Array | Kind::Hash) {
            return None;
        }
        for i in 0..node.child_count() {
            let child = node.child(i)?;
            if !child.is(Kind::Varname) {
                continue;
            }
            for j in 0..child.child_count() {
                let gc = child.child(j)?;
                if gc.is(Kind::Scalar) {
                    return Some(gc);
                }
            }
        }
        None
    }

    /// Check if this node is a block-deref outer node (e.g. @{...} or %{...}).
    pub(super) fn is_block_deref(&self, node: Node<'a>) -> bool {
        for i in 0..node.child_count() {
            if let Some(child) = node.child(i) {
                if child.is(Kind::Varname) {
                    for j in 0..child.child_count() {
                        if let Some(gc) = child.child(j) {
                            if gc.is(Kind::Block) {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        false
    }

    pub(super) fn visit_container_ref(&mut self, node: Node<'a>) {
        if self.visit_deref_container(node) {
            return;
        }
        // Container variables: $hash{key}, @arr[0], etc.
        // The container itself is a ref to the underlying variable
        if let Ok(text) = node.utf8_text(self.source) {
            // Map container sigil to the declared sigil
            let canonical = self.canonicalize_container(node, text);
            let access = self.determine_access(node);
            self.add_ref(
                RefKind::ContainerAccess,
                node_to_span(node),
                canonical,
                access,
            );
        }
    }

    /// An element/slice/`$#` access through a deref (`${EXPR}[0]`,
    /// `@$x{..}`, `$#{EXPR}`) names no variable of its own: the operand is
    /// visited for its refs, and a constant name (`${"abel"}[0]`) is the
    /// package aggregate it names. `false` = a named container, not a deref.
    fn visit_deref_container(&mut self, node: Node<'a>) -> bool {
        let Some(operand) = crate::cst::deref_operand(node) else { return false };
        if let Some(sigil) = crate::cst::container_sigil(self.syntax, node) {
            let access = self.determine_access(node);
            for (name, span, folded_from) in self.symbolic_variables(node, sigil) {
                let idx = self.refs.len();
                self.add_ref(RefKind::ContainerAccess, span, name, access);
                self.refs[idx].folded_from = folded_from;
            }
        }
        if operand.is(Kind::Block) {
            self.queue_children(operand);
        } else {
            self.queue_node(operand);
        }
        true
    }

    /// `$#foo` — arraylen. TSP gives us a distinct `arraylen` node
    /// with a `varname` child; the access resolves to `@foo`. We emit
    /// a ContainerAccess ref so goto-def and rename treat it like
    /// any other indirect access into the array.
    pub(super) fn visit_arraylen_ref(&mut self, node: Node<'a>) {
        if self.visit_deref_container(node) {
            return;
        }
        let bare = match find_varname_child(node).and_then(|v| v.utf8_text(self.source).ok()) {
            Some(b) => b,
            None => return,
        };
        let access = self.determine_access(node);
        self.add_ref(
            RefKind::ContainerAccess,
            node_to_span(node),
            format!("@{}", bare),
            access,
        );
    }

    pub(super) fn visit_function_call(&mut self, node: Node<'a>) {
        // Indirect-object filehandle: `print FH LIST` / `say FH ...` /
        // `printf FH ...` parses as the print verb whose `arguments` is a
        // nested call with `function` = the bareword filehandle. The
        // bareword is a filehandle, not a sub — don't emit a FunctionCall
        // ref for it (otherwise every `print STDERR ...` flags STDERR as
        // unresolved). Visit the real payload args; skip the verb-as-func.
        if self.is_indirect_object_filehandle_call(node) {
            self.queue_children(node);
            return;
        }
        if let Some(io) = self.indirect_method_call(node) {
            self.visit_indirect_method_call(node, io);
            return;
        }
        // Symbolic-code-deref call: `&{ EXPR }(...)`. The `function` field is
        // a `function` wrapping a `code_deref_expression`, NOT a sub name —
        // its text is `&{$z}`, not a callable identifier. Emitting a
        // FunctionCall ref here would flag the deref text as an unresolved
        // sub. The `code_deref_expression` arm in `visit_node` narrows the
        // operand to CodeRef; just descend so it runs.
        if node
            .field(Field::Function)
            .map(|f| f.is(Kind::CodeDerefExpression) || code_deref_in(f).is_some())
            .unwrap_or(false)
        {
            self.queue_children(node);
            return;
        }
        if let Some(func_node) = node.field(Field::Function) {
            if let Ok(raw) = func_node.utf8_text(self.source) {
                // `goto &Foo::bar` / `&Foo::bar()` — the leading `&` is the
                // code-ref sigil; the call targets sub `Foo::bar`. Strip it so
                // FQ resolution and the ref's `target_name` see the real sub
                // name (`&{...}` derefs and `&$var` are handled / skipped
                // above — only a static `&name` reaches here). `raw` keeps the
                // node-aligned text for span math.
                let name = crate::cst::sub_by_sigil(node, self.source).unwrap_or(raw);
                let resolved_package = self.resolve_call_package(name, node.start_position());
                if let Some(pkg) = resolved_package.clone().or_else(|| self.current_package.clone()) {
                    self.plain_called_subs.insert((pkg, bare_name(name).to_string()));
                }
                // Narrowest span (rule #7): for a qualified call
                // (`Foo::Bar::baz()`) the renamable/highlightable token is
                // the bare tail, not the whole `::` path — so rename rewrites
                // only `baz` and the qualifier survives. `target_name` keeps
                // the full path (the hash-key binding + provenance rely on
                // it); resolution sites read `unqualified_target_name()`.
                // The qualifier's PackageRef goes first: the call's own ref
                // must stay `refs.len() - 1` for the bookkeeping below.
                self.add_qualifier_ref(func_node, raw);
                let ref_span = fq_tail_span(func_node, raw);
                self.add_bound_ref(
                    RefKind::FunctionCall,
                    ref_span,
                    name.to_string(),
                    AccessKind::Read,
                    resolved_package
                        .clone()
                        .map(|package| RefBinding::Function { package }),
                );
                self.call_refs.entry(node.id()).or_default().push(self.refs.len() - 1);
                // Even-position stringy args → HashKeyAccess refs
                // owned by the callee's named input. Same
                // mechanism as method-call args; covers
                // `Foo::new(key => val)` and helpers like
                // `connect(timeout => 30)`.
                if let Some(args) = node.field(Field::Arguments) {
                    let here = self.current_package.clone();
                    self.pending_call_arg_keys.push((args, self.refs.len() - 1, bare_name(name).to_string(), here));
                }
                // A builtin's row is asked with `raw`: `&push(...)` and `&eval;`
                // call the file's own sub of that name, never the builtin.
                if let Some(obs) = crate::model::builtins::builtin_first_arg_use(raw) {
                    if let Some(first_arg) = self.first_call_arg(node) {
                        self.observe(first_arg, node, obs);
                    }
                }
                // `bless $self, $class` promotes $self to ClassName($class)
                // so post-bless `$self->method` resolves (H4).
                if crate::model::conventions::core_function(raw) == "bless" {
                    self.visit_bless_call(node);
                }
                // Framework accessor synthesis: `has` calls in Moo/Moose/Mojo::Base packages
                if name == "has" {
                    if let Some(mode) = self.current_package.as_ref()
                        .and_then(|pkg| self.framework_modes.get(pkg).copied())
                    {
                        self.visit_has_call(node, mode);
                    }
                }
                // `option` (MooX::Options) is a `has` with extra option-parsing
                // keys (format/doc/...). Synthesis is identical, so route it
                // through the same path in the package's framework mode. Gated
                // on the package actually importing `option` (per the
                // framework-mode manifest) so an unrelated `option(...)` sub
                // elsewhere isn't read as an attribute declaration.
                if name == "option" && self.imports.keyword(self.import_scope_at(node.start_position()), "option").is_some() {
                    if let Some(mode) = self.current_package.as_ref()
                        .and_then(|pkg| self.framework_modes.get(pkg).copied())
                    {
                        self.visit_has_call(node, mode);
                    }
                }
                // Moose/Moo `extends 'Parent'` — register parent classes
                if name == "extends" {
                    if let Some(pkg) = self.current_package.clone() {
                        if self.framework_modes.contains_key(&pkg) {
                            self.extended_packages.insert(pkg.clone());
                            self.visit_extends_call(node, &pkg);
                        }
                    }
                }
                // Moo/Moose role `requires NAMES` — declared method
                // contracts the composer must fulfill. Gated on the
                // role sugar actually being in scope (a plain class
                // never imports `requires`) so a user-defined sub of
                // the same name doesn't synthesize bogus methods.
                if name == "requires" && self.imports.keyword(self.import_scope_at(node.start_position()), "requires").is_some() {
                    if let Some(pkg) = self.current_package.clone() {
                        if self.framework_modes.contains_key(&pkg) {
                            self.visit_requires_call(node, &pkg);
                        }
                    }
                }
                // Moose/Moo `with 'Role'` — register roles as parents for method resolution
                if name == "with" {
                    if let Some(pkg) = self.current_package.clone() {
                        if self.framework_modes.contains_key(&pkg) {
                            self.visit_extends_call(node, &pkg);
                        }
                    }
                }
                // push @EXPORT, 'foo', 'bar' / push @EXPORT_OK, 'foo';
                // push / unshift / splice @ISA, ...
                if let Some(edit) = crate::model::builtins::list_end_edit(raw) {
                    self.visit_array_edit_call(node, edit);
                }

                // Call-wrapped `%EXPORT_TAGS` table:
                // `Readonly::Hash our %EXPORT_TAGS => ( tag => [...], ... )`
                // (and Const::Fast / any wrapper). The args are
                // `<%EXPORT_TAGS declaration> => <table list>`; we recognize the
                // declared variable, not the wrapper function (rule #10), and
                // fold the trailing table list the same as a plain assignment.
                self.fold_call_wrapped_export_tags(node);

                // Moose/Moo method modifiers: `around`/`before`/`after foo => sub {...}`.
                // The anonymous sub body is a method body — its invocant parameter needs to
                // be typed as the enclosing class. `around` takes `($orig, $self, @args)`,
                // so the invocant is at position 1; `before`/`after` take `($self, @args)`,
                // position 0. Set `modifier_invocant_pos` so `visit_anonymous_sub` (called
                // when `visit_children` descends into the sub arg) marks the right param.
                // Only applies in Moo/Moose contexts; other frameworks/plain-Perl `around`
                // calls aren't affected because `framework_modes` won't contain the package.
                let is_modifier = matches!(name, "around" | "before" | "after");
                if is_modifier {
                    if let Some(pkg) = self.current_package.as_ref() {
                        if matches!(
                            self.framework_modes.get(pkg),
                            Some(FrameworkMode::Moo | FrameworkMode::Moose)
                        ) {
                            self.modifier_invocant_pos = Some(if name == "around" { 1 } else { 0 });
                        }
                    }
                }

                // Runtime-exporter setup in function-call form:
                // `Sub::Exporter::setup_exporter({ exports => [...] })`.
                // Match on the unqualified tail so the package prefix
                // (which the caller may have aliased) isn't load-bearing.
                let tail = crate::model::file_analysis::split_qualified(name, &crate::model::conventions::PERL_SPELLINGS).1;
                if tail == "setup_exporter" {
                    if let Some(args) = node.field(Field::Arguments) {
                        self.detect_exporter_setup_call(tail, args);
                    }
                }

                // Runtime-exporter declaration calls (recognizing literal
                // setup syntax, same idiom as the `has`/`extends` branches
                // above — builder parsing of framework syntax, not
                // consumer-side shape-branching). Exporter::Extensible's
                // `export(...)` and Exporter::Declare's `exports(...)` take
                // a flat name list; Exporter::Declare's `export NAME => sub`
                // and `default_export NAME => sub` take a name + coderef.
                // Gated on the package having `use`d the relevant exporter
                // so an unrelated `sub export {}` in some other module isn't
                // mistaken for a declaration.
                if matches!(name, "export" | "exports" | "default_export")
                    && self.package_uses_exporter_declare_family()
                {
                    match name {
                        "exports" => self.detect_export_name_list_call(node),
                        // `export(qw/.../)` (Extensible, parens + qw) vs
                        // `export NAME => sub` (Declare, fat-comma pair):
                        // the qw / pure-name-list form has no fat comma, the
                        // pair form's second arg is a coderef. Try the pair
                        // form first; fall back to the list form.
                        "export" => {
                            if self.is_export_pair_call(node) {
                                self.detect_export_pair_call(node);
                            } else {
                                self.detect_export_name_list_call(node);
                            }
                        }
                        "default_export" => self.detect_export_pair_call(node),
                        _ => {}
                    }
                }
            }
        }
        // A topic-route DSL's scope function (`group { … }` in lite)
        // brackets the implicit base, and its verbs read the base in
        // force (`link_topic_route_bases`). The names come from the
        // plugin manifest.
        if let Some(dsl) = self.active_topic_dsl() {
            let called = node.field(Field::Function).and_then(|f| f.utf8_text(self.source).ok());
            if called == Some(dsl.group_fn.as_str()) {
                self.topic_group_spans.push(node_to_span(node));
            } else if called.is_some_and(|c| dsl.verbs.iter().any(|v| v == c)) {
                self.topic_verb_calls.push(node_to_span(node));
            }
        }
        // If `modifier_invocant_pos` wasn't consumed by a nested `visit_anonymous_sub`
        // (malformed or modifier-without-sub-body code), clear it so it doesn't leak
        // to the next anonymous sub in the file.
        self.queue_children_then(node, |b| b.modifier_invocant_pos = None);
    }

    /// True when `node` is the bareword-filehandle argument of a
    /// `print`/`printf`/`say` call: `print FH LIST`. Perl parses the
    /// leading no-paren bareword as the indirect-object filehandle, which
    /// tree-sitter models as a nested `ambiguous_function_call_expression`
    /// (function = the filehandle, arguments = the print list) sitting in
    /// the verb's `arguments` slot. The parenthesized form `print foo(...)`
    /// parses as a `function_call_expression` instead, so it's a real call
    /// and never matches here.
    ///
    /// KLUDGE — works around a parser gap (docs/parser-shortcomings.md G4):
    /// the grammar already emits an `indirect_object` node for `print $fh`
    /// and `print {$fh}`, but NOT for the bareword form, which degrades to
    /// the function-call shape this guard sniffs out. Once upstream extends
    /// `indirect_object` to accept a bareword filehandle, delete this guard
    /// and consume the `indirect_object` node directly.
    pub(super) fn is_indirect_object_filehandle_call(&self, node: Node<'a>) -> bool {
        if !node.is(Kind::AmbiguousFunctionCallExpression) {
            return false;
        }
        // The filehandle must be a plain bareword identifier (no sigil).
        let func = match node.field(Field::Function) {
            Some(f) => f,
            None => return false,
        };
        let fh_text = match func.utf8_text(self.source) {
            Ok(t) => t,
            Err(_) => return false,
        };
        if fh_text.is_empty()
            || !fh_text.chars().next().map_or(false, |c| c.is_ascii_alphabetic() || c == '_')
            || !fh_text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
        {
            return false;
        }
        // Parent must be a print-family verb, with `node` in its argument slot.
        let parent = match self.syntax.parent(node) {
            Some(p) => p,
            None => return false,
        };
        if !matches!(
            parent.kind_of(),
            Kind::AmbiguousFunctionCallExpression | Kind::FunctionCallExpression
        ) {
            return false;
        }
        if parent.field(Field::Arguments).map(|a| a.id()) != Some(node.id()) {
            return false;
        }
        matches!(
            parent
                .field(Field::Function)
                .and_then(|f| f.utf8_text(self.source).ok()),
            Some("print" | "printf" | "say")
        )
    }

    /// Handle `push` / `unshift` / `splice` on an array: `@ISA` edits
    /// extend the package's parents; `push @EXPORT, 'foo', 'bar'` appends
    /// to the export lists.
    pub(super) fn visit_array_edit_call(&mut self, node: Node<'a>, edit: WriteKey) {
        // The array, then the values: `push (@a), (x, y)` is
        // `push @a, x, y`, groups splice.
        let Some(args) = crate::cst::argument_list(node) else { return };
        let children: Vec<Node> = if crate::cst::is_list_literal(args) {
            crate::cst::list_elements(args)
        } else {
            vec![args]
        };
        let Some(&first) = children.first() else { return };
        self.record_list_edit(node, first, edit.clone(), &children[1..]);
        if !first.is(Kind::Array) { return; }
        let arr_name = match first.utf8_text(self.source) {
            Ok(t) => t,
            Err(_) => return,
        };
        let rest = &children[1..];
        let appends = edit == WriteKey::Append;
        let edit = match edit {
            WriteKey::Append => super::visit_use::IsaEdit::Append,
            WriteKey::Prepend => super::visit_use::IsaEdit::Prepend,
            WriteKey::Insert(_) => {
                let operand = |i: usize| {
                    rest.get(i).map(|n| n.utf8_text(self.source).ok().and_then(|t| t.trim().parse::<i64>().ok()))
                };
                super::visit_use::IsaEdit::Splice { offset: operand(0), length: operand(1) }
            }
            // An end taken off adds no parent and no export.
            _ => return,
        };
        let values = match edit {
            super::visit_use::IsaEdit::Splice { .. } => rest.get(2..).unwrap_or_default(),
            _ => rest,
        };
        self.record_isa_write(arr_name, first, edit, values);
        if !appends { return; }

        let is_export = arr_name.ends_with("@EXPORT") && !arr_name.ends_with("@EXPORT_OK");
        let is_export_ok = arr_name.ends_with("@EXPORT_OK");
        if !is_export && !is_export_ok { return; }

        // Extract string values from remaining args
        let mut values = Vec::new();
        for child in &children[1..] {
            values.extend(self.extract_string_names(*child));
            self.record_export_member_sites(*child);
        }
        if !values.is_empty() {
            if is_export {
                self.export.extend(values);
            } else {
                self.export_ok.extend(values);
            }
        }
    }

    // ---- Runtime exporter modeling ----
    //
    // Static analysis can't run an exporter's `import()`, so we model the
    // declarative *setup* shapes: the names a package registers as exports
    // map to same-named subs in the package. We feed the discovered names
    // into `export_ok` — the existing `@EXPORT_OK` plumbing then drives
    // goto-def (`resolve_imported_function` → same-named sub), cross-file
    // `refs_to` (the consumer's `use X 'name'` FunctionCall ref pins to X;
    // the def is a `Sub { package: X }` symbol), and diagnostic suppression
    // (`find_exporters`). Generators (Exporter::Extensible `-name` entries,
    // inline coderefs) are best-effort: the name resolves to a same-named
    // sub if one exists, else goto-def stops at the `use` line. Tags
    // (`-tag`, `:tag`) and sigil'd vars (`$x`, `@y`) are group/var
    // vocabulary, not subs — skipped. Conditional/computed exports built
    // at runtime are unmodeled.

    /// Add `names` to `export_ok` (the package's exported vocabulary),
    /// deduped against what's already there. The defining sub is the
    /// same-named symbol — no separate provenance, matching how `@EXPORT_OK`
    /// names already trace to their subs via the resolver.
    pub(super) fn record_runtime_exports(&mut self, names: impl IntoIterator<Item = String>) {
        for name in names {
            if name.is_empty() { continue; }
            if !self.export_ok.contains(&name) && !self.export.contains(&name) {
                self.export_ok.push(name);
            }
        }
    }

    /// Form 2 recognizer: does `body` contain a `push @EXPORT, @{"${var}::EXPORT"}`
    /// (or `@EXPORT_OK`) where the symbolic deref interpolates the loop variable
    /// `loop_var`? Matched by shape (rule #10): a `push` whose first arg is an
    /// `@EXPORT`/`@EXPORT_OK` array and whose later args include a symbolic
    /// array-deref naming `${loop_var}...::EXPORT[_OK]`. The loop-list resolution
    /// (caller) decides which modules; this only confirms the re-export pattern.
    pub(super) fn body_has_symbolic_export_push(&self, body: Node<'a>, loop_var: &str) -> bool {
        // The interpolated scalar is the bare varname (`m` for `$m`/`${m}`).
        let bare = loop_var.trim_start_matches('$');
        self.find_symbolic_export_push(body, bare)
    }

    pub(super) fn find_symbolic_export_push(&self, node: Node<'a>, loop_var_bare: &str) -> bool {
        if matches!(
            node.kind_of(),
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression
        ) {
            if let Some(func) = node.field(Field::Function) {
                if func.utf8_text(self.source).ok().and_then(crate::model::builtins::list_end_edit) == Some(WriteKey::Append) {
                    if let Some(args) = node.field(Field::Arguments) {
                        if self.push_args_reexport_export(args, loop_var_bare) {
                            return true;
                        }
                    }
                }
            }
        }
        for i in 0..node.named_child_count() {
            if let Some(child) = node.named_child(i) {
                if self.find_symbolic_export_push(child, loop_var_bare) {
                    return true;
                }
            }
        }
        false
    }

    /// `push @EXPORT, @{"${m}::EXPORT"}` arg list: first arg an `@EXPORT`/
    /// `@EXPORT_OK` array, a later arg a symbolic deref of `${m}...::EXPORT[_OK]`.
    pub(super) fn push_args_reexport_export(&self, args: Node<'a>, loop_var_bare: &str) -> bool {
        let first = crate::cst::nth_element(args, 0);
        let target_is_export = first
            .and_then(|f| if f.is(Kind::Array) { f.named_child(0) } else { None })
            .filter(|v| v.is(Kind::Varname))
            .and_then(|v| v.utf8_text(self.source).ok())
            .map(|t| matches!(t, "EXPORT" | "EXPORT_OK"))
            .unwrap_or(false);
        if !target_is_export {
            return false;
        }
        crate::cst::NodeExt::elements(&args)
            .skip(1)
            .any(|arg| self.is_symbolic_export_deref(arg, loop_var_bare))
    }

    /// True if `node` is `@{"${var}::EXPORT"}` / `@{"${var}::EXPORT_OK"}` — a
    /// symbolic array-deref whose interpolated string both references the loop
    /// scalar `loop_var_bare` and targets an `::EXPORT`/`::EXPORT_OK` package var.
    pub(super) fn is_symbolic_export_deref(&self, node: Node<'a>, loop_var_bare: &str) -> bool {
        if !node.is(Kind::Array) {
            return false;
        }
        // `@{ "..." }` parses as array > varname > block > ... interpolated string.
        let mut refs_loop_var = false;
        let mut targets_export = false;
        Self::scan_interpolated_export_target(
            node,
            self.source,
            loop_var_bare,
            &mut refs_loop_var,
            &mut targets_export,
        );
        refs_loop_var && targets_export
    }

    pub(super) fn scan_interpolated_export_target(
        node: Node<'a>,
        source: &[u8],
        loop_var_bare: &str,
        refs_loop_var: &mut bool,
        targets_export: &mut bool,
    ) {
        if node.is(Kind::InterpolatedStringLiteral) {
            if let Some(content) = node.named_child(0) {
                if let Ok(text) = content.utf8_text(source) {
                    // Static literal portion holds `::EXPORT[_OK]`; the
                    // interpolated scalar is a child node, so check raw text.
                    if text.contains("::EXPORT") {
                        *targets_export = true;
                    }
                }
                // The interpolated scalar (`${m}`) is a `scalar` child whose
                // varname is the loop var.
                for i in 0..content.named_child_count() {
                    if let Some(child) = content.named_child(i) {
                        if child.is(Kind::Scalar) {
                            if let Some(vn) = child.named_child(0) {
                                if vn.utf8_text(source) == Ok(loop_var_bare) {
                                    *refs_loop_var = true;
                                }
                            }
                        }
                    }
                }
            }
        }
        for i in 0..node.named_child_count() {
            if let Some(child) = node.named_child(i) {
                Self::scan_interpolated_export_target(
                    child, source, loop_var_bare, refs_loop_var, targets_export,
                );
            }
        }
    }

    /// Record a re-export edge to `module` — "this module's surface includes
    /// `module`'s surface." Deduped; the package's own name and empty/sigil'd
    /// junk are skipped. `ExportSurface` walks these transitively at query time.
    pub(super) fn record_reexport_edge(&mut self, module: &str) {
        let module = module.trim();
        if module.is_empty() {
            return;
        }
        // A package re-exporting itself is a no-op edge (and a cycle the
        // query-time seen-set would absorb anyway); drop it here for cleanliness.
        if self.current_package.as_deref() == Some(module) {
            return;
        }
        if !self.reexport_modules.iter().any(|m| m == module) {
            self.reexport_modules.push(module.to_string());
        }
    }

    /// Form 1 (static splice): scan an `@EXPORT`/`@EXPORT_OK` assignment RHS for
    /// `@OtherPkg::EXPORT` / `@OtherPkg::EXPORT_OK` array-deref elements and mint
    /// a re-export edge to each `OtherPkg`. The CST shape is an `array` node
    /// whose `varname` text is the fully-qualified `Pkg::EXPORT[_OK]`; we strip
    /// the trailing `::EXPORT`/`::EXPORT_OK` to recover the package. Recognized
    /// by shape (rule #10): any qualified export-var deref in the list is an edge.
    pub(super) fn record_static_splice_reexports(&mut self, node: Node<'a>) {
        let mut edges = Vec::new();
        Self::collect_export_var_derefs(node, self.source, &mut edges);
        for pkg in edges {
            self.record_reexport_edge(&pkg);
        }
    }

    /// Walk `node` for `array` deref elements whose varname is `Pkg::EXPORT` or
    /// `Pkg::EXPORT_OK`, pushing the bare `Pkg` onto `out`.
    pub(super) fn collect_export_var_derefs(node: Node<'a>, source: &[u8], out: &mut Vec<String>) {
        if node.is(Kind::Array) {
            if let Some(varname) = node.named_child(0) {
                if varname.is(Kind::Varname) {
                    if let Ok(text) = varname.utf8_text(source) {
                        if let Some(pkg) = Self::package_from_export_var(text) {
                            out.push(pkg);
                        }
                    }
                }
            }
        }
        for i in 0..node.named_child_count() {
            if let Some(child) = node.named_child(i) {
                Self::collect_export_var_derefs(child, source, out);
            }
        }
    }

    /// `Foo::Bar::EXPORT` / `Foo::Bar::EXPORT_OK` → `Some("Foo::Bar")`.
    /// Anything else (an unqualified `EXPORT`, a non-export var) → `None`.
    pub(super) fn package_from_export_var(var: &str) -> Option<String> {
        for suffix in ["::EXPORT_OK", "::EXPORT"] {
            if let Some(pkg) = var.strip_suffix(suffix) {
                if !pkg.is_empty() {
                    return Some(pkg.to_string());
                }
            }
        }
        None
    }

    /// Fold `%EXPORT_TAGS` membership into the export surface. A tag table is
    /// a `tag => [ name, ... ], ...` literal: a flat list alternating tag-name
    /// keys (`autoquoted_bareword`/string at even positions) with member-array
    /// values (`anonymous_array_expression` at odd positions). Only the *member*
    /// names are exports — the tag names are selectors, not subs — so we pull
    /// names from the value arrays only and feed them into `export_ok` (same
    /// surface as `@EXPORT_OK`; `exports_name` / `find_exporters` then answer
    /// `true`). Recognized by shape, so the plain `our %EXPORT_TAGS = (...)`
    /// assignment and the call-wrapped `Readonly::Hash our %EXPORT_TAGS => (...)`
    /// (and Const::Fast and friends) ride the same path — `table` is just the
    /// list literal, whatever produced it.
    pub(super) fn fold_export_tags_table(&mut self, table: Node<'a>) {
        let mut names = Vec::new();
        // Track the most recent tag-name key so each value array attributes its
        // members to the right tag for the `:tag` consumer selector. The table
        // is a flat `key => [..], key2 => [..]` list, so the key precedes its
        // array in named-child order.
        let mut pending_tag: Option<String> = None;
        for child in crate::cst::list_elements(table) {
            // Member names live in the value arrays (after each tag key); the
            // bareword/string keys are selectors, not subs, so they're skipped.
            if child.is(Kind::AnonymousArrayExpression) {
                let members = Self::keep_sub_export_names(self.extract_string_names(child));
                if let Some(tag) = pending_tag.take() {
                    self.export_tags.entry(tag).or_default().extend(members.iter().cloned());
                }
                names.extend(members);
                self.record_export_member_sites(child);
            } else if let Ok(text) = child.utf8_text(self.source) {
                // A tag-name key: a bareword/string before its member array.
                // `:DEFAULT` is the Exporter alias for `@EXPORT`, synthesized in
                // `ExportSurface`, so don't store it as a literal tag here.
                let tag = text.trim().trim_matches(|c| c == '\'' || c == '"').trim_start_matches([':', '-']);
                if !tag.is_empty() {
                    pending_tag = Some(tag.to_string());
                }
            }
        }
        // Tag members are sub names exactly like `@EXPORT_OK` entries; drop
        // sigil'd globals / nested tag refs the array might have contributed.
        let names = Self::keep_sub_export_names(names);
        self.record_runtime_exports(names);
    }

    /// Recognize a call whose args declare `%EXPORT_TAGS` and fold the trailing
    /// table — the `Readonly::Hash our %EXPORT_TAGS => (...)` shape (Const::Fast
    /// and any other wrapper ride the same path). The wrapper function is not
    /// load-bearing; the witness is the declared variable. The args are a flat
    /// list `<%EXPORT_TAGS declaration>, <table list>`; fold every following
    /// list once we've seen the declaration.
    pub(super) fn fold_call_wrapped_export_tags(&mut self, node: Node<'a>) {
        let Some(args) = node.field(Field::Arguments) else { return };
        let mut saw_export_tags_decl = false;
        for i in 0..args.named_child_count() {
            let Some(child) = args.named_child(i) else { continue };
            if !saw_export_tags_decl {
                if child.is(Kind::VariableDeclaration)
                    && child
                        .utf8_text(self.source)
                        .map_or(false, |t| t.trim_end().ends_with("%EXPORT_TAGS"))
                {
                    saw_export_tags_decl = true;
                }
                continue;
            }
            if matches!(
                crate::cst::literal_shape(child),
                Some(LiteralShape::List | LiteralShape::ArrayRef)
            ) {
                self.fold_export_tags_table(child);
            }
        }
    }

    /// Record export-list member tokens under `node` (their per-word spans)
    /// so the post-walk pass can ref the ones that name a local sub. Applies
    /// the same sub-name filter as the export-surface folds: sigil'd globals
    /// and `-tag` / `:group` selectors aren't subs and never get a ref.
    pub(super) fn record_export_member_sites(&mut self, node: Node<'a>) {
        let pkg = self.current_package.clone();
        for (text, span) in self.extract_string_list(node) {
            if text
                .chars()
                .next()
                .map_or(false, |c| c == '_' || c.is_ascii_alphabetic())
            {
                self.note_export_member(text, span, pkg.clone());
            }
        }
    }

    /// One export-list member of `pkg`: its token site for the ref pass and
    /// the package's export of the sub.
    pub(super) fn note_export_member(&mut self, name: String, span: Span, pkg: Option<String>) {
        self.exported_subs.insert((pkg.clone(), name.clone()));
        self.export_member_sites.push((name, span, pkg));
    }

    /// Emit a `FunctionCall` ref for each recorded export-member site whose
    /// name matches a local `Sub`/`Method` symbol in the same package. Runs
    /// post-walk so forward-declared subs (the export list precedes them) are
    /// visible. A member that names no local sub (or a tag-name key, which is
    /// never recorded) produces no ref — so references/goto-def stay clean.
    pub(super) fn emit_export_member_refs(&mut self) {
        let sites = std::mem::take(&mut self.export_member_sites);
        for (name, span, pkg) in sites {
            let is_local_sub = self.symbols.callables_in(&name, pkg.as_deref()).next().is_some();
            if !is_local_sub {
                continue;
            }
            // Post-walk: the scope stack is empty, so `add_ref`'s
            // `current_scope()` would panic. The file scope is the right home
            // for an export-list ref anyway (it sits at package top level).
            let scope = self.scopes.first().map(|s| s.id).unwrap_or(ScopeId(0));
            self.refs.push(Ref {
                kind: RefKind::FunctionCall,
                span,
                scope,
                target_name: name,
                access: AccessKind::Read,
                binding: pkg.map(|package| RefBinding::Function { package }),
                folded_from: None,
                arg_count: None,
                evaluated_before: self.evaluated_before_span(span),
            });
        }
    }

    /// Pin FunctionCall refs the walk left unresolved (`resolved_package:
    /// None`) to a local sub of the same name in the call's enclosing package.
    /// The walk-time `resolve_call_package` only sees subs declared *before*
    /// the call (it reads the symbols as collected), so a forward reference
    /// — a call above its `sub` — never pinned. That made goto-def /
    /// references / rename silently miss every forward call, while diagnostics
    /// (post-walk name lookup) did not — a resolution asymmetry. This
    /// post-walk pass closes it so forward and backward calls resolve
    /// identically; order-independent by construction (every sub + ref exists).
    pub(super) fn pin_unresolved_call_packages(&mut self) {
        let mut pins: Vec<(usize, String)> = Vec::new();
        for (i, r) in self.refs.every().enumerate() {
            if !matches!(r.kind, RefKind::FunctionCall | RefKind::Bareword) || r.binding.is_some() {
                continue;
            }
            if crate::model::file_analysis::split_qualified(&r.target_name, &crate::model::conventions::PERL_SPELLINGS).0.is_some() {
                continue; // qualified calls already pin at walk time (step 1)
            }
            // Pin ONLY to a local sub in the call's OWN enclosing package
            // (`package_at_pos` is the canonical span-containment query — block-
            // scoped `{ package X; }` aware). A same-named sub in a DIFFERENT
            // local package is NOT this call's target: it may be an imported sub
            // of that name, which cross-file resolution owns. (An earlier
            // unique-local fallback pinned to it and hijacked the import.)
            let Some(encl) = self.package_at_pos(r.span.start) else { continue };
            if self.symbols.callables_in(&r.target_name, Some(encl)).next().is_some() {
                pins.push((i, encl.to_string()));
            }
        }
        for (i, pkg) in pins {
            self.refs[i].bind_function_package(pkg);
        }
    }

    /// Does this `substitution_regexp` carry the `/e` modifier (replacement is
    /// evaluated as Perl code)?
    /// Keep only entries that name a sub: a plain bareword. Sigil'd vars
    /// (`$x`/`@y`/`%z` — exported package globals, not subs) and tags
    /// (`-tag`/`:group` — Exporter::Extensible export groups) are dropped.
    /// The same-named-sub resolution only makes sense for sub names.
    pub(super) fn keep_sub_export_names(names: impl IntoIterator<Item = String>) -> Vec<String> {
        names
            .into_iter()
            .filter(|n| {
                n.chars()
                    .next()
                    .map_or(false, |c| c == '_' || c.is_ascii_alphabetic())
            })
            .collect()
    }

    /// True if the current package `use`d an exporter whose vocabulary
    /// includes `export` / `exports` / `default_export` as declaration
    /// verbs — Exporter::Extensible or Exporter::Declare (incl. its
    /// `-magic` / role variants whose names start with that prefix).
    /// Gates the call-name detection so a plain `sub export {}` elsewhere
    /// isn't read as an export declaration.
    pub(super) fn package_uses_exporter_declare_family(&self) -> bool {
        let Some(pkg) = self.current_package.as_ref() else { return false };
        let Some(uses) = self.package_uses.get(pkg) else { return false };
        uses.iter().any(|m| {
            m == "Exporter::Extensible"
                || m == "Exporter::Declare"
                || m.starts_with("Exporter::Declare::")
        })
    }

    /// True if the current package `use`d an exporter that defines the
    /// method-call setup verbs `setup_import_methods` (Moose::Exporter) /
    /// `add_type` (Type::Library, Exporter::Tiny, Type::Tiny). Gates those
    /// method-call detections so an unrelated `$x->add_type({name=>...})`
    /// or `$x->setup_import_methods(...)` elsewhere isn't read as an export
    /// declaration (false cross-file goto-def + suppressed diagnostics).
    pub(super) fn package_uses_moose_exporter_or_type_library(&self) -> bool {
        let Some(pkg) = self.current_package.as_ref() else { return false };
        let Some(uses) = self.package_uses.get(pkg) else { return false };
        uses.iter().any(|m| {
            m == "Moose::Exporter"
                || m == "Type::Library"
                || m == "Type::Tiny"
                || m == "Exporter::Tiny"
                || m.starts_with("Type::Library::")
        })
    }

    /// Distinguish `export NAME => sub {...}` (Exporter::Declare pair form)
    /// from `export(qw/.../)` / `export('a', 'b')` (name-list form). The
    /// pair form's second positional is a coderef; the list form's args are
    /// all names. We treat presence of an `anonymous_subroutine_expression`
    /// (or `\&sub` reference) among the args as the pair-form signal.
    pub(super) fn is_export_pair_call(&self, node: Node<'a>) -> bool {
        let Some(args) = node.field(Field::Arguments) else { return false };
        for i in 0..args.named_child_count() {
            if let Some(c) = args.named_child(i) {
                if matches!(c.kind_of(), Kind::AnonymousSubroutineExpression | Kind::RefgenExpression) {
                    return true;
                }
            }
        }
        false
    }

    /// `export( qw( foo $bar -tag ) )` / `exports(qw/a b/)` — Exporter::
    /// Extensible's `export(...)` and Exporter::Declare's `exports(...)`.
    /// Both take a flat name list; only the sub-name entries are kept.
    pub(super) fn detect_export_name_list_call(&mut self, node: Node<'a>) {
        let Some(args) = node.field(Field::Arguments) else { return };
        let names = Self::keep_sub_export_names(self.extract_string_names(args));
        self.record_runtime_exports(names);
    }

    /// `export NAME => sub {...}` / `default_export NAME => sub {...}`
    /// (Exporter::Declare). The first positional is the exported name; the
    /// value is an inline coderef (or, if absent, a same-named sub). We
    /// model the name → same-named sub edge; the inline coderef body isn't
    /// a separately-addressable symbol, so goto-def lands on a `sub NAME`
    /// if the author also defined one (common) and otherwise on the `use`
    /// line. Honest limit: anonymous-only exports aren't resolvable.
    pub(super) fn detect_export_pair_call(&mut self, node: Node<'a>) {
        let Some(args) = node.field(Field::Arguments) else { return };
        // First named child is the export name (bareword or string).
        let Some(first) = crate::cst::nth_element(args, 0) else { return };
        let names: Vec<String> = self.extract_node_string(first).into_iter().collect();
        self.record_runtime_exports(Self::keep_sub_export_names(names));
    }

    /// `sub foo : Export(...)` / `sub foo :Export` — Exporter::Extensible's
    /// method-attribute export form. The sub's own name is the export; the
    /// attribute's args are tags/options, not names. Called from `visit_sub`
    /// with the sub name already known.
    pub(super) fn detect_export_attribute(&mut self, node: Node<'a>, sub_name: &str) {
        let Some(attrs) = node.field(Field::Attributes) else { return };
        let mut has_export_attr = false;
        for i in 0..attrs.named_child_count() {
            let Some(attr) = attrs.named_child(i) else { continue };
            if !attr.is(Kind::Attribute) { continue; }
            let attr_name = attr
                .field(Field::Name)
                .and_then(|n| n.utf8_text(self.source).ok());
            if attr_name == Some("Export") {
                has_export_attr = true;
                break;
            }
        }
        if has_export_attr {
            self.record_runtime_exports(Self::keep_sub_export_names([sub_name.to_string()]));
        }
    }

    /// Scan an `IMPORTER_MENU` sub body for `export => [...]` /
    /// `export_ok => [...]` fat-comma pairs in its return list and record
    /// the named subs. Walks the body for a `return` (or trailing) list;
    /// for each `export`/`export_ok` bareword key, pulls names from the
    /// following arrayref. Best-effort static read — a menu built at
    /// runtime (loops, conditionals, computed keys) isn't covered.
    pub(super) fn detect_importer_menu(&mut self, sub_node: Node<'a>) {
        let Some(body) = sub_node.field(Field::Body) else { return };
        // Collect every list_expression under the body (the return list and
        // its operands). We look at the immediate children of each list for
        // `key => [...]` pairs rather than recursing into the arrayrefs.
        let mut lists: Vec<Node<'a>> = Vec::new();
        Self::collect_list_expressions(body, &mut lists);
        // Collect first, record after — `for_each_pair_in_list` holds a
        // shared borrow of self that `record_runtime_exports` (mut) can't
        // overlap.
        let mut names: Vec<String> = Vec::new();
        for list in lists {
            self.for_each_pair_in_list(list, |key, val| {
                if matches!(key, "export" | "export_ok") {
                    names.extend(Self::keep_sub_export_names(self.extract_element_names(&val)));
                }
                true
            });
        }
        self.record_runtime_exports(names);
    }

    /// Depth-first collect every `list_expression` node reachable from
    /// `node` (used to find the menu pairs anywhere in a return body).
    pub(super) fn collect_list_expressions(node: Node<'a>, out: &mut Vec<Node<'a>>) {
        if node.is(Kind::ListExpression) {
            out.push(node);
        }
        for i in 0..node.named_child_count() {
            if let Some(c) = node.named_child(i) {
                Self::collect_list_expressions(c, out);
            }
        }
    }

    /// An edit of an end of an array (`push @q, v`, `shift @q`, `pop @q`) is
    /// a write to a part of it: one delta per pushed value, in order, each
    /// value read where the list is read, or where one of them may give a
    /// list (`push @q, f(), 3`), one delta of the list they are written as.
    /// A `splice` at the front is the shifts and the `unshift` it stands for
    /// (its offset 0, its length a literal). The array is a named one, the
    /// array a scalar refers to (`@$r`, `@{$r}`), or the one an element holds
    /// (`@{ $h->{k} }`, `$h->{k}->@*`), which the edit writes below.
    pub(super) fn record_list_edit(&mut self, call: Node<'a>, array: Node<'a>, key: crate::model::file_analysis::WriteKey, values: &[Node<'a>]) {
        use crate::model::file_analysis::{EntryGives, WriteKey};
        use crate::model::witnesses::WrittenValue;
        for v in values {
            self.emit_expr_witness(*v);
        }
        let (mut edits, key, added) = match key {
            // Its values follow its offset and length.
            WriteKey::Insert(_) => {
                let added = values.get(2..).unwrap_or_default();
                match self.splice_written(values) {
                    (Some(0), Taken::Count(n)) if n <= super::visit_decl::MAX_UNPACKED_PLACES => (vec![(WriteKey::Shift, None); n], WriteKey::Prepend, added),
                    (Some(0), Taken::Rest) => (vec![(WriteKey::Clear, None)], WriteKey::Prepend, added),
                    (offset, _) => {
                        let key = WriteKey::Insert(offset.and_then(|n| u32::try_from(n).ok()).unwrap_or(0));
                        (if added.is_empty() { vec![(key.clone(), None)] } else { Vec::new() }, key, added)
                    }
                }
            }
            WriteKey::Append | WriteKey::Prepend if !values.is_empty() => (Vec::new(), key, values),
            key => (vec![(key.clone(), None)], key, &[][..]),
        };
        let entries: Vec<_> = added.iter().map(|v| self.list_entry(*v)).collect();
        // One delta per value, in the order the values stand once added:
        // `unshift @a, 1, 2` puts 2 in front first.
        if entries.iter().all(|e| e.gives == EntryGives::One) {
            let mut ones: Vec<_> = entries.into_iter().map(|e| (key.clone(), Some(WrittenValue::Of(e.value)))).collect();
            if key == WriteKey::Prepend {
                ones.reverse();
            }
            edits.extend(ones);
        } else {
            edits.push((key, Some(WrittenValue::List(entries))));
        }
        self.record_container_edits(call, array, self.current_scope(), edits);
    }

    /// Where a `splice` whose operands after the array are `operands` starts
    /// and what it takes, `None` and `Computed` where that is computed: an
    /// offset left out is 0, a length left out takes the rest.
    fn splice_written(&self, operands: &[Node<'a>]) -> (Option<usize>, Taken) {
        let literal = |n: &Node<'a>| n.utf8_text(self.source).ok().and_then(|t| t.trim().parse::<usize>().ok());
        let offset = operands.first().map_or(Some(0), literal);
        let taken = operands.get(1).map_or(Taken::Rest, |n| literal(n).map_or(Taken::Computed, Taken::Count));
        (offset, taken)
    }

    /// How many values the call `node` leaves `@_` short by, where it edits
    /// it: `Some(None)` where the count is not written.
    pub(super) fn args_taken(&self, node: Node<'a>) -> Option<Option<ArgsTaken>> {
        let front = |n: i64| ArgsTaken { front: n, back: 0 };
        let back = |n: i64| ArgsTaken { front: 0, back: n };
        if let Some(end) = crate::cst::bare_list_end_taken(node, self.source) {
            return Some(Some(if end == 0 { front(1) } else { back(1) }));
        }
        let edit = crate::cst::callee_word(node, self.source).and_then(crate::model::builtins::list_end_edit)?;
        let args = crate::cst::call_args(node);
        let (array, operands) = args.split_first()?;
        if !crate::cst::names_arg_array(*array, self.source) {
            return None;
        }
        let count = |values: &[Node<'a>]| {
            values.iter().all(|v| self.entry_gives(*v) == crate::model::file_analysis::EntryGives::One).then_some(values.len() as i64)
        };
        Some(match edit {
            WriteKey::Shift => Some(front(1)),
            WriteKey::Pop => Some(back(1)),
            WriteKey::Prepend => count(operands).map(|n| front(-n)),
            WriteKey::Append => count(operands).map(|n| back(-n)),
            WriteKey::Insert(_) => match self.splice_written(operands) {
                (Some(offset), Taken::Count(n)) => {
                    count(&operands[2..]).map(|added| n as i64 - added).map(|n| if offset == 0 { front(n) } else { back(n) })
                }
                _ => None,
            },
            _ => None,
        })
    }

    /// Record edits of a whole array or hash as writes to a part of what
    /// names it, each with the value it stores: a named one, the one a
    /// scalar refers to (`@$r`, `$r->%*`), one an element holds, or one an
    /// accessor hands out. `write` makes them, and all land as it ends, in
    /// this order.
    pub(super) fn record_container_edits(
        &mut self,
        write: Node<'a>,
        container: Node<'a>,
        scope: crate::model::file_analysis::ScopeId,
        edits: Vec<(crate::model::file_analysis::WriteKey, Option<crate::model::witnesses::WrittenValue>)>,
    ) {
        let lands = super::extract::past_node(self.syntax, write);
        let name = match crate::cst::container_reference(container) {
            Some(elem) if matches!(elem.kind_of(), Kind::HashElementExpression | Kind::ArrayElementExpression) => {
                for (key, value) in edits {
                    self.record_key_write_through(elem, value, false, scope, Some(super::extract::ContainerEdit { key: Some(key), write }));
                }
                return;
            }
            Some(r) if crate::cst::is_plain_scalar(r) => r.utf8_text(self.source).ok().map(str::to_string),
            // An accessor's result (`push @{ $self->items }, $x`): the
            // values land in the slot it reads.
            Some(r) => {
                if let Some(root) = self.stored_root(r) {
                    for (key, value) in edits {
                        self.record_stored_write(root.clone(), vec![key], value, false, lands);
                    }
                }
                return;
            }
            None => match container.kind_of() {
                Kind::Array | Kind::Hash => container.utf8_text(self.source).ok().map(str::to_string),
                Kind::SliceExpression | Kind::KeyvalExpression => container
                    .field(Field::Hash)
                    .or_else(|| container.field(Field::Array))
                    .and_then(|c| crate::cst::canonical_container_name(self.syntax, c, self.source)),
                _ => crate::cst::canonical_container_name(self.syntax, container, self.source),
            },
        };
        let Some(var_text) = name else { return };
        self.record_named_edits(write, var_text, scope, edits);
    }

    /// `record_container_edits` of the array or hash `var_text` names.
    pub(super) fn record_named_edits(
        &mut self,
        write: Node<'a>,
        var_text: String,
        scope: crate::model::file_analysis::ScopeId,
        edits: Vec<(crate::model::file_analysis::WriteKey, Option<crate::model::witnesses::WrittenValue>)>,
    ) {
        use crate::model::file_analysis::KeyWrite;
        let lands = super::extract::past_node(self.syntax, write);
        let in_place = edits.iter().any(|(key, _)| *key == crate::model::file_analysis::WriteKey::Clear);
        let since = self.key_writes.len();
        for (key, rhs) in edits {
            self.key_writes.push(KeyWrite {
                var_text: var_text.clone(),
                key,
                path: Vec::new(),
                scope,
                span: lands,
                rhs,
                replaces: false,
                written_by: None,
            });
        }
        self.place_rewritten(&var_text, &[], in_place, write, lands.start);
        self.note_part_write(write, var_text, since);
    }

    /// What a whole array or hash behind a reference holds once `write`
    /// assigns it: nothing it held, then what is assigned.
    pub(super) fn record_referent_write(&mut self, write: Node<'a>, target: Node<'a>, assigned: Assigned<'a>, scope: crate::model::file_analysis::ScopeId) {
        use crate::model::conventions::Sigil;
        use crate::model::file_analysis::{EntryGives, WriteKey};
        use crate::model::witnesses::{ListEntry, WitnessAttachment, WrittenValue};
        let Some(sigil) = crate::cst::whole_referent(target) else { return };
        let mut edits = vec![(WriteKey::Clear, None)];
        match assigned {
            Assigned::Nothing => {}
            Assigned::Values(list) => {
                let value = WitnessAttachment::Expr(node_to_span(list));
                edits.push(match sigil {
                    Sigil::Hash => (WriteKey::Merge, Some(WrittenValue::Of(value))),
                    _ => (WriteKey::Append, Some(WrittenValue::List(vec![ListEntry { value, gives: EntryGives::List }]))),
                });
            }
            Assigned::Unseen => edits.push((WriteKey::Unknown, None)),
        }
        self.record_container_edits(write, target, scope, edits);
    }

    /// Extract exported function name(s) from a glob assignment in `sub import`.
    /// Handles: `*{"${caller}::np"} = \&np`, `*{"$caller\::$imported"} = \&p`,
    /// `*{$caller . '::confess'} = \&confess`, and loop patterns.
    /// Returns one or more caller-visible names (from the glob string after "::"),
    /// falling back to the RHS \&name if the glob name is dynamic.
    pub(super) fn extract_glob_export_names(&self, glob_node: Node<'a>, assign_node: Node<'a>) -> Vec<String> {
        // Try to extract from glob's interpolated string: the name after "::"
        // AST: glob > varname > block > expression_statement > interpolated_string_literal > string_content
        let names = self.extract_names_from_glob(glob_node);
        if !names.is_empty() {
            return names;
        }

        // Fallback: extract function name from RHS \&name
        // AST: refgen_expression > function > varname
        if let Some(right) = assign_node.field(Field::Right) {
            return self.extract_names_from_refgen(right);
        }
        vec![]
    }

    /// Synthesize a local Sub symbol for each name installed via typeglob
    /// assignment whose RHS produces a sub/coderef. Shape-driven (rule #10),
    /// mirroring the DBIC `add_columns` / `mk_group_accessors` producers: the
    /// LHS glob name is the authoritative source, the RHS is the "is this a
    /// sub?" gate. Without this, glob-installed subs (File::Fetch, IPC::Cmd,
    /// File::Path, Type::Tiny) never become symbols and every call site flags
    /// unresolved. Dynamic names (`*{$runtime}`, unfoldable concat) are skipped
    /// rather than guessed.
    pub(super) fn synthesize_glob_assigned_sub(&mut self, glob_node: Node<'a>, assign_node: Node<'a>) {
        // Gate on RHS shape: only a sub-producing rvalue installs a callable.
        let Some(right) = assign_node.field(Field::Right) else { return };
        if right.is(Kind::Glob) {
            self.alias_glob(glob_node, right, assign_node);
            return;
        }
        if !self.glob_rhs_is_sub(right) {
            return;
        }
        let names = self.glob_install_names(glob_node, assign_node);
        // `\&name` installs `name`'s sub: pair each installed name with the
        // name it reads, one loop iteration at a time.
        let pairs: Vec<(String, String)> = self
            .per_iteration(assign_node, |b| {
                match (b.glob_install_names(glob_node, assign_node).as_slice(), b.extract_names_from_refgen(right).as_slice()) {
                    ([installed], [source]) => Some((installed.clone(), source.clone())),
                    _ => None,
                }
            })
            .into_iter()
            .flatten()
            .collect();
        let at_package = self.import_scope_at(assign_node.start_position()).package().to_string();
        let sel_span = node_to_span(glob_node);
        let def_span = node_to_span(assign_node);
        let written = self.passed_callable(right).filter(|c| c.is(Kind::AnonymousSubroutineExpression)).map(|sub| {
            let params = self.extract_params(sub);
            self.ensure_anon_sub_symbol(sub, &params)
        });
        for name in names {
            let source = pairs.iter().find(|(installed, _)| *installed == name).map(|(_, source)| source.clone());
            // Glob into another package (`*Other::foo = ...`) installs `foo`;
            // local call sites and goto use the unqualified tail. The glob
            // string's package prefix is authoritative for attribution:
            // `*{ 'DateTime::' . $sub } = __PACKAGE__->can($sub)` synthesizes
            // the tail under `DateTime`, not the file's own `current_package`
            // (`DateTime::PP`), so `Member{DateTime, _ymd2rd}` resolves.
            // Unqualified names stay under the current package.
            let (target_pkg, local) = match crate::model::file_analysis::split_qualified(&name, &crate::model::conventions::PERL_SPELLINGS) {
                (Some(prefix), tail) if !prefix.is_empty() => {
                    (Some(prefix.to_string()), tail.to_string())
                }
                _ => (self.current_package.clone(), name.clone()),
            };
            if local.is_empty() {
                continue;
            }
            let alias = self.add_symbol_in_package(
                local,
                SymKind::Sub,
                def_span,
                sel_span,
                SymbolDetail::Sub {
                    params: vec![],
                    is_method: false,
                    doc: None,
                    opaque_return: false,
                    is_constant: false,
                    lexical: false,
                    returns_own_keys: false,
                },
                Namespace::Language,
                target_pkg,
            );
            self.glob_installs.insert(alias);
            if let Some(source) = source {
                let spellings = &crate::model::conventions::PERL_SPELLINGS;
                let (pkg, sub) = match crate::model::file_analysis::split_qualified(&source, spellings) {
                    (Some(prefix), tail) if !prefix.is_empty() => (prefix.to_string(), tail.to_string()),
                    _ => (at_package.clone(), source),
                };
                self.glob_aliases.push((alias, super::GlobSource::Named(pkg, sub)));
            } else if let Some(written) = written {
                self.glob_aliases.push((alias, super::GlobSource::Written(written)));
            }
        }
    }

    /// `*a = *Pkg::b` — the alias binds `a` to whatever `Pkg::b` is. An
    /// imported `b` becomes an import row of the same binding in `a`'s
    /// package, so the call resolves to the producer (IO::Socket::SSL's
    /// `*weaken = *IO::Socket::SSL::weaken` lands on Scalar::Util). A `b`
    /// the file declares as a sub mints a local sub, as `\&Pkg::b` does.
    /// Anything else (a scalar or array glob, a name declared elsewhere)
    /// binds nothing: a glob alias copies every slot, so its name alone
    /// does not say it is callable.
    fn alias_glob(&mut self, glob_node: Node<'a>, right: Node<'a>, assign_node: Node<'a>) {
        let at = assign_node.start_position();
        let spellings = &crate::model::conventions::PERL_SPELLINGS;
        let sources = self.glob_install_names(right, assign_node);
        let [source] = sources.as_slice() else { return };
        let source = source.clone();
        let (src_pkg, src_local) = match crate::model::file_analysis::split_qualified(&source, spellings) {
            (Some(prefix), tail) if !prefix.is_empty() => (prefix.to_string(), tail.to_string()),
            _ => (self.import_scope_at(at).package().to_string(), source.clone()),
        };
        let imported = self
            .imports
            .binding(ImportScope::in_package(&src_pkg).parsed_before(at), &src_local)
            .map(|(imp, sym)| (imp.module_name.clone(), sym.remote().to_string()));
        let declared = imported.is_none()
            && self.symbols.callables_in(&src_local, Some(&src_pkg)).any(|s| s.kind == SymKind::Sub);
        if imported.is_none() && !declared {
            return;
        }
        let def_span = node_to_span(assign_node);
        for name in self.glob_install_names(glob_node, assign_node) {
            let (dst_pkg, local) = match crate::model::file_analysis::split_qualified(&name, spellings) {
                (Some(prefix), tail) if !prefix.is_empty() => (prefix.to_string(), tail.to_string()),
                _ => (self.import_scope_at(at).package().to_string(), name.clone()),
            };
            if local.is_empty() {
                continue;
            }
            match &imported {
                Some((module, remote)) => self.imports.push(Import::new(
                    module.clone(),
                    vec![ImportedSymbol::renamed(local, remote.clone())],
                    def_span,
                    dst_pkg,
                )),
                None => {
                    let alias = self.add_symbol_in_package(
                        local,
                        SymKind::Sub,
                        def_span,
                        node_to_span(glob_node),
                        SymbolDetail::Sub {
                            params: vec![],
                            is_method: false,
                            doc: None,
                            opaque_return: false,
                            is_constant: false,
                            lexical: false,
                            returns_own_keys: false,
                        },
                        Namespace::Language,
                        Some(dst_pkg),
                    );
                    self.glob_installs.insert(alias);
                }
            }
        }
    }

    /// Is this RHS node a sub/coderef rvalue (anon sub, `\&name` alias, or a
    /// scalar holding a coderef)? The gate for glob-assign symbol synthesis.
    pub(super) fn glob_rhs_is_sub(&self, right: Node<'a>) -> bool {
        match right.kind_of() {
            // `sub {...}`, `\&name` / `\&$var`.
            _ if crate::cst::is_written_callable(right) => true,
            // `*name = $coderef;` — a scalar presumed to hold a code ref. The
            // LHS-name gate keeps this from over-firing on truly-dynamic globs.
            Kind::Scalar => true,
            // CG-3b: `*{ 'Pkg::' . $sub } = __PACKAGE__->can($sub)` (DateTime::PP)
            // — `->can(...)` yields a coderef. Recognize as sub-producing so the
            // glob installs a symbol. `can` on any package/`__PACKAGE__`/class
            // invocant qualifies; the LHS-name gate still requires a
            // statically-derivable target name.
            Kind::MethodCallExpression => self.method_call_yields_coderef(right),
            // Conditional install: `*name = $cond ? \&a : sub {...}` (Try::Tiny's
            // `*_subname = $su ? \&Sub::Util::set_subname : sub {...}`, Path::Tiny's
            // `*_same = IS_WIN32() ? sub{} : sub{}`). The glob holds a coderef in
            // every branch, so the name is callable iff BOTH arms are sub-producing.
            Kind::ConditionalExpression => {
                let arm = |f: Field| {
                    right
                        .field(f)
                        .is_some_and(|n| self.glob_rhs_is_sub(n))
                };
                arm(Field::Consequent) && arm(Field::Alternative)
            }
            _ => false,
        }
    }

    /// Does this method call yield a coderef? Today: the universal `->can(NAME)`
    /// (UNIVERSAL::can returns the method's coderef or undef). Invocant must be a
    /// class-ish receiver (`Pkg`, `__PACKAGE__`, a bareword/package node) — not a
    /// `$obj` instance, where `->can` is equally valid but the name list it feeds
    /// (cross-package glob targets) only makes sense for class injection.
    pub(super) fn method_call_yields_coderef(&self, node: Node<'a>) -> bool {
        let Some(method) = node.field(Field::Method) else { return false };
        if method.utf8_text(self.source).ok() != Some("can") {
            return false;
        }
        match node.field(Field::Invocant).map(|n| n.kind_of()) {
            Some(Kind::Package | Kind::Bareword | Kind::Func0opCallExpression) => true,
            _ => false,
        }
    }

    /// Resolve the statically-derivable name(s) the glob LHS installs into.
    /// Returns empty when fully dynamic (no fabrication).
    ///
    /// Shapes: `*name` (static), `*{ 'literal' }` (string block),
    /// `*$m` (loop var, via constant folding), `*{ $runtime }` / unfoldable
    /// concat → empty.
    pub(super) fn glob_install_names(&self, glob_node: Node<'a>, assign_node: Node<'a>) -> Vec<String> {
        // First child is `varname` for the bare form (`*name`) or a
        // `glob_deref_expression` wrapping the block for `*{ EXPR }` — both
        // expose the operand as their first named child, so the index walk
        // below is shape-agnostic.
        let Some(head) = glob_node.named_child(0) else { return vec![] };

        // Bare static name: `*name` / `*Foo::bar` — varname has no inner block.
        if head.named_child_count() == 0 {
            if let Ok(text) = head.utf8_text(self.source) {
                if !text.is_empty() {
                    return vec![text.to_string()];
                }
            }
            return vec![];
        }

        let Some(inner) = head.named_child(0) else { return vec![] };
        match inner.kind_of() {
            // `*$m = ...` — scalar (loop var). Resolve via constant folding so
            // `for my $m (qw/a b/)` installs both names; bail on unknown vars.
            Kind::Scalar => self.glob_name_from_scalar(inner),
            // `*{ ... }` — block expression. Derive only when literal-ish.
            Kind::Block => self.glob_name_from_block(inner, assign_node),
            _ => vec![],
        }
    }

    /// `*$m` — resolve the scalar to concrete name(s) via constant folding.
    pub(super) fn glob_name_from_scalar(&self, scalar: Node<'a>) -> Vec<String> {
        let Some(varname) = scalar.named_child(0) else { return vec![] };
        let bare = varname.utf8_text(self.source).unwrap_or("");
        if bare.is_empty() {
            return vec![];
        }
        self.resolve_constant_strings(&format!("${}", bare), scalar).unwrap_or_default()
    }

    /// `*{ EXPR }` — derive name(s) from the block's single expression.
    pub(super) fn glob_name_from_block(&self, block: Node<'a>, _assign_node: Node<'a>) -> Vec<String> {
        let inner = (|| {
            let stmt = block.named_child(0)?;
            stmt.named_child(0)
        })();
        let Some(expr) = inner else { return vec![] };
        self.enumerate_string_values(expr)
    }

    /// The statically enumerable string values an expression can take, or
    /// empty when not decidable (a call, an unknown variable, a non-`.`
    /// operator). The general "what strings is this expression" query —
    /// folds string literals, interpolations over known loop/lexical vars
    /// (`"get_$name"`), constant/loop-var refs (`$name`, a `use constant`),
    /// and `.`-concatenation of the same (`'find_' . $name`). An
    /// undecidable operand collapses the whole result to empty (honest: no
    /// partial guess). Consumers structurally project these into symbols:
    /// glob-install name derivation (`*{"…"} = sub`) and dynamic helper /
    /// plugin registration names (`$app->helper("get_$name" => …)`).
    pub(super) fn enumerate_string_values(&self, expr: Node<'a>) -> Vec<String> {
        match (crate::cst::literal_shape(expr), expr.kind_of()) {
            // An interpolating string folds its parts; a plain one is its text.
            (Some(LiteralShape::Str), Kind::InterpolatedStringLiteral) => {
                self.try_fold_interpolated_string(expr)
            }
            (Some(LiteralShape::Str), _) => crate::cst::string_content_text(expr, self.source).into_iter().collect(),
            (Some(LiteralShape::List), _) => crate::cst::nth_element(expr, 0)
                .map(|c| self.enumerate_string_values(c))
                .unwrap_or_default(),
            (None, Kind::BinaryExpression) => self.try_fold_string_concat(expr),
            (None, Kind::Scalar | Kind::Array | Kind::Hash | Kind::Bareword) => self
                .resolve_constant_strings(expr.utf8_text(self.source).unwrap_or(""), expr)
                .unwrap_or_default(),
            _ => vec![],
        }
    }

    /// Fold a `.`-concatenation of constant-resolvable operands into name(s).
    /// Returns empty if any operand can't be resolved to a concrete string —
    /// the "don't fabricate a partial name" boundary.
    pub(super) fn try_fold_string_concat(&self, node: Node<'a>) -> Vec<String> {
        // Cartesian product across operands so a loop-var operand expands.
        let mut acc: Vec<String> = vec![String::new()];
        for child in crate::cst::NodeExt::elements(&node) {
            let pieces: Vec<String> = match child.kind_of() {
                Kind::StringLiteral => crate::cst::string_content_text(child, self.source).into_iter().collect(),
                Kind::InterpolatedStringLiteral => self.try_fold_interpolated_string(child),
                Kind::BinaryExpression => self.try_fold_string_concat(child),
                Kind::Scalar => {
                    let varname = child.named_child(0);
                    match varname.and_then(|v| v.utf8_text(self.source).ok()) {
                        Some(bare) if !bare.is_empty() => self
                            .resolve_constant_strings(&format!("${}", bare), child)
                            .unwrap_or_default(),
                        _ => vec![],
                    }
                }
                _ => vec![],
            };
            if pieces.is_empty() {
                return vec![]; // unresolvable operand → don't guess
            }
            acc = acc
                .iter()
                .flat_map(|prefix| pieces.iter().map(move |p| format!("{}{}", prefix, p)))
                .collect();
        }
        acc.into_iter().filter(|s| !s.is_empty()).collect()
    }

    /// Walk the glob's interpolated string AST to find the exported name(s) after "::".
    pub(super) fn extract_names_from_glob(&self, glob_node: Node<'a>) -> Vec<String> {
        // glob > (varname | glob_deref_expression) > block > expression_statement
        //   > interpolated_string_literal — the head node differs by spelling
        //   (`*name` vs `*{ EXPR }`) but the index walk is the same.
        let content = (|| {
            let head = glob_node.named_child(0)?;
            let block = head.named_child(0)?;
            let expr_stmt = block.named_child(0)?;
            let interp = expr_stmt.named_child(0)?;
            if !interp.is(Kind::InterpolatedStringLiteral) { return None; }
            let c = interp.named_child(0)?;
            if c.is(Kind::StringContent) { Some(c) } else { None }
        })();
        let content = match content {
            Some(c) => c,
            None => return vec![],
        };

        // Walk string_content: find the last "::" in literal segments,
        // then the part after it is the exported name (literal or variable).
        let content_bytes = &self.source[content.start_byte()..content.end_byte()];
        let content_text = match std::str::from_utf8(content_bytes) {
            Ok(t) => t,
            Err(_) => return vec![],
        };

        // Find the last separator in the raw content.
        let sep = crate::model::conventions::PERL_SEP;
        let colons_pos = match content_text.rfind(sep) {
            Some(p) => p,
            None => return vec![],
        };
        let after_colons = colons_pos + sep.len();

        // Check if there's a named child (scalar variable) that starts after the "::"
        let last_idx = match content.named_child_count().checked_sub(1) {
            Some(i) => i,
            None => return vec![],
        };
        let last_child = match content.named_child(last_idx) {
            Some(c) => c,
            None => return vec![],
        };
        if last_child.is(Kind::Scalar) && last_child.start_byte() >= content.start_byte() + after_colons {
            // The name is a variable like $imported or $name — resolve via constant folding.
            // Use scalar > varname to get the canonical name (without ${} braces).
            if let Some(varname_node) = last_child.named_child(0) {
                let bare_name = varname_node.utf8_text(self.source).unwrap_or("");
                let lookup_key = format!("${}", bare_name);
                if let Some(values) = self.resolve_constant_strings(&lookup_key, last_child) {
                    return values;
                }
            }
            return vec![];
        }

        // The name is literal text after "::"
        let suffix = &content_text[after_colons..];
        if !suffix.is_empty() && !suffix.starts_with('$') {
            return vec![suffix.to_string()];
        }

        vec![]
    }

    /// Extract bare function name(s) from a `\&name` or `\&$var` refgen expression.
    pub(super) fn extract_names_from_refgen(&self, refgen: Node<'a>) -> Vec<String> {
        if !refgen.is(Kind::RefgenExpression) {
            return vec![];
        }
        let func = match refgen.named_child(0) {
            Some(f) if f.is(Kind::Function) => f,
            _ => return vec![],
        };
        // `\&{ EXPR }` — symbolic code-deref. The operand is the target
        // (e.g. `\&{$name}` resolves through `$name`'s constant value,
        // `\&{"$pkg::$sym"}` is a runtime string we can't statically name).
        if let Some(code_deref) = code_deref_in(func) {
            if let Some(operand) = code_deref_operand(code_deref) {
                if operand.is(Kind::Scalar) {
                    if let Some(scalar_varname) = operand.named_child(0) {
                        let bare_name = scalar_varname.utf8_text(self.source).unwrap_or("");
                        let lookup_key = format!("${}", bare_name);
                        if let Some(values) = self.resolve_constant_strings(&lookup_key, operand) {
                            return values;
                        }
                    }
                }
            }
            return vec![];
        }
        // function > varname, possibly containing a scalar child (for \&$name)
        let varname = match func.named_child(0) {
            Some(v) => v,
            None => return vec![],
        };
        if let Some(scalar) = varname.named_child(0) {
            if scalar.is(Kind::Scalar) {
                // \&$name — resolve variable via scalar > varname (canonical, no ${} braces)
                if let Some(scalar_varname) = scalar.named_child(0) {
                    let bare_name = scalar_varname.utf8_text(self.source).unwrap_or("");
                    let lookup_key = format!("${}", bare_name);
                    if let Some(values) = self.resolve_constant_strings(&lookup_key, scalar) {
                        return values;
                    }
                }
                return vec![];
            }
        }
        // Bare name like \&np — varname text is the function name
        match varname.utf8_text(self.source) {
            Ok(name) => vec![name.to_string()],
            Err(_) => vec![],
        }
    }
}

/// How many values edits of `@_` leave it short by at each end: `shift` one
/// at the front, `pop` one at the back, `unshift @_, $x` one fewer.
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct ArgsTaken {
    pub(super) front: i64,
    pub(super) back: i64,
}

/// How many values a `splice` is written to take out.
enum Taken {
    Count(usize),
    /// Everything from its offset on: no length is written.
    Rest,
    Computed,
}
