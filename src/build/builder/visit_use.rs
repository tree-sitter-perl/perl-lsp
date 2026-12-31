//! Import-side visitors: `use` processing, constants, import/export
//! lists, string folding, assignments, and callee-symbol lookup.

use super::*;
use super::visit_calls::Assigned;
use crate::cst::LiteralShape;
use crate::model::file_analysis::{Binding, EntryGives, FileLoad, LoadRuns, Place, StringPattern};
use crate::model::witnesses::{JoinRole, ListEntry, ScalarReads, Witness, WitnessAttachment, WitnessPayload, WitnessSource};

impl<'a> Builder<'a> {
    pub(super) fn visit_use(&mut self, node: Node<'a>) {
        self.visit_use_line(node);
        // The list is `Module->import(LIST)`'s arguments, evaluated like any
        // call's: what it names, references and aliases is read here. Queued
        // last, so both walks see the line's own facts first.
        // TODO(begin-order): the import runs at compile time, before every
        // runtime statement of the file, but its effects sit at the line's
        // position, so file-level code above it reads the place as the
        // declaration left it. Rule: a use line's and a BEGIN block's effects
        // reach every runtime read in the file.
        if let Some(args) = crate::cst::argument_list(node) {
            self.queue_node(args);
        }
    }

    /// A `use` line's list as plugins see it. Only a plugin reads it.
    fn use_args(&mut self, list: Vec<Node<'a>>) -> Vec<plugin::ArgInfo> {
        if self.plugins.is_empty() {
            return Vec::new();
        }
        let mut args = Vec::new();
        for arg in self.flat_call_args(list) {
            if !arg.is(Kind::QuotedWordList) {
                args.push(self.arg_info_for(arg));
                continue;
            }
            let mut words = Vec::new();
            self.extract_qw_word_spans(arg, &mut words);
            args.extend(words.into_iter().map(|(text, span)| plugin::ArgInfo::word(text, span)));
        }
        args
    }

    /// The folders a `use lib` line names, each as far as it is spelled.
    fn record_lib_roots(&mut self, node: Node<'a>) {
        for arg in self.flat_call_args(crate::cst::call_args(node)) {
            let folders = if arg.is(Kind::QuotedWordList) {
                let mut words = Vec::new();
                self.extract_qw_word_spans(arg, &mut words);
                words.iter().map(|(word, _)| StringPattern::from(word)).collect()
            } else {
                self.string_patterns(arg)
            };
            for folder in folders {
                let says_which = folder.complete().map_or_else(|| folder.names_a_file(), |whole| !whole.is_empty());
                if says_which && !self.lib_roots.contains(&folder) {
                    self.lib_roots.push(folder);
                }
            }
        }
    }

    fn visit_use_line(&mut self, node: Node<'a>) {
        // Thin shim: pull the value triple off the CST node and hand it
        // to the value-taking worker. `process_use` runs the actual
        // framework-detection, package_uses tracking, import emission,
        // and plugin dispatch — shared with `EmitAction::SyntheticUse`
        // so kit plugins (`use Co::Base -Class` → SyntheticUse "Moo")
        // hit the exact same code path the user's literal `use Moo`
        // would.
        let Some(module_node) = node.field(Field::Module) else { return };
        let Ok(module_name) = module_node.utf8_text(self.source) else { return };
        let raw_args = self.extract_mojo_base_args(node);
        let (words, _qw_close) = self.extract_use_import_list(node);
        let negated = crate::cst::is_negated_use(node);
        let imports: Vec<String> = words.into_iter().map(|(text, _)| text.into()).collect();
        let args = self.use_args(crate::cst::call_args(node));

        // `use lib` is not an import — it prepends search-path roots to the
        // asker's @INC, which is what decides WHICH file a module name means
        // for this file (`t/lib` for a test, `lib` for the app). Recorded as
        // spelled; which folders that is, is the reader's question.
        if module_name == "lib" && !negated {
            self.record_lib_roots(node);
        }

        // `use if COND, Foo => LIST` is `use Foo LIST` where COND holds, and
        // code that calls what it brings runs there too.
        if module_name == "if" {
            self.process_conditional_use(node, negated);
            return;
        }

        // Importer consumer form: `use Importer 'M' => qw/foo bar/` imports
        // foo/bar *from M*, not from Importer. Re-target so the import refs
        // and the `Import` entry pin to M — then the existing imported-symbol
        // resolution (goto-def → M's sub; cross-file refs_to) crosses to M.
        // The first stringy arg is the source module; the rest are names.
        // Honest limit: `Importer->import(...)`-style or hashref menu forms
        // aren't covered — only the `use Importer 'M' => @names` line.
        if module_name == "Importer" {
            if let Some((source_module, names)) = imports.split_first() {
                if crate::model::file_analysis::split_qualified(source_module, &crate::model::conventions::PERL_SPELLINGS).0.is_some() {
                    self.process_use(
                        source_module.clone(),
                        raw_args,
                        names.to_vec(),
                        args.get(1..).unwrap_or_default().to_vec(),
                        negated,
                        node_to_span(node),
                        node_to_span(module_node),
                        Some(node),
                        None,
                    );
                    return;
                }
            }
        }

        self.process_use(
            module_name.to_string(),
            raw_args,
            imports,
            args,
            negated,
            node_to_span(node),
            node_to_span(module_node),
            Some(node),
            None, // real source — default `Namespace::Language` on the Module
        );
        // `use Sub::Exporter -setup => { exports => [...] }` declares this
        // package's exports inline — model them so consumers' imports resolve.
        if module_name == "Sub::Exporter" {
            self.detect_sub_exporter_use(node);
        }
        // `use Class::Tiny qw/a b/` / `use Class::Tiny { a => ..., b => ... }`
        // declares rw accessors at the use site (no `has` keyword), so
        // synthesis hangs off the `use` node rather than a framework-mode
        // `has` dispatch. The module is matched by name, like Sub::Exporter
        // above; the import shape decides which words are attributes.
        if module_name == "Class::Tiny" {
            self.visit_class_tiny_use(node);
        }
    }

    fn process_conditional_use(&mut self, node: Node<'a>, negated: bool) {
        let Some(args) = crate::cst::argument_list(node) else { return };
        let mut args = crate::cst::list_elements_or_self(args).into_iter().skip(1);
        let Some(module) = args.next() else { return };
        let named = match module.kind_of() {
            Kind::AutoquotedBareword | Kind::Bareword => module.utf8_text(self.source).ok().map(|name| (name.to_string(), node_to_span(module))),
            _ => crate::cst::string_value(module, self.source).map(|(name, span)| (name.into(), span)),
        };
        let Some((name, name_span)) = named else { return };
        let given: Vec<_> = args.collect();
        let words: Vec<_> = given.iter().flat_map(|arg| self.import_words(*arg)).collect();
        let list: Vec<String> = words.iter().map(|(word, _)| word.to_string()).collect();
        self.add_ref(RefKind::PackageRef, name_span, name.clone(), AccessKind::Read);
        self.add_import_name_refs(&name, words);
        let args = self.use_args(given);
        self.process_use(name, list.clone(), list, args, negated, node_to_span(node), name_span, None, None);
    }

    /// `use Class::Tiny` synthesizes a rw accessor per attribute name plus the
    /// constructor hash key, mirroring the Moo/Moose `has 'x' => (is=>'rw')`
    /// artifacts (Method symbol + constructor `HashKeyDef`). Class::Tiny
    /// accessors carry no isa constraint, so there's no return type to
    /// publish — just provenance, so `--dump-package` shows the synth origin.
    ///
    /// Two import shapes, both rw:
    ///   `use Class::Tiny qw( a b c );`            — qw list, each word an attr
    ///   `use Class::Tiny { a => $def, b => sub };` — hashref, each KEY an attr
    pub(super) fn visit_class_tiny_use(&mut self, node: Node<'a>) {
        let Some(pkg) = self.current_package.clone() else { return };
        let mut attr_names: Vec<(KnownText, Span)> = Vec::new();
        // The combined form `use Class::Tiny qw(a), { b => ... }` wraps both
        // arg shapes in a `list_expression`, so descend into it.
        self.collect_class_tiny_attrs(node, &mut attr_names);
        if attr_names.is_empty() {
            return;
        }

        let owner = HashKeyOwner::named_input(Some(pkg), "new");
        for (name, sel_span) in &attr_names {
            // rw accessor: one Method symbol serves getter and writer. No isa
            // → no return type, so no accessor witness (only provenance).
            let acc_id = self.add_symbol(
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
            self.record_framework_accessor_witness(
                acc_id,
                name,
                None,
                "Class::Tiny",
                format!("Class::Tiny `use` accessor `{}` (rw)", name),
            );
            // Constructor key: `Pkg->new(name => ...)` connects to the attr.
            self.add_symbol(
                name.to_string(),
                SymKind::HashKeyDef,
                node_to_span(node),
                *sel_span,
                SymbolDetail::HashKeyDef {
                    owner: owner.clone(),
                    is_dynamic: false,
                },
            );
        }
    }

    /// A package global of the current package declared at `span` for the
    /// whole package, as `use vars` does (`EmitAction::PackageVariable`). A qualified or
    /// sigil-less name declares nothing.
    pub(super) fn declare_package_variable(&mut self, name: String, span: Span) {
        let Some(sigil) = name.chars().next() else { return };
        if !crate::model::conventions::PERL_SPELLINGS.is_sigil(sigil)
            || crate::model::conventions::split_qualified_var(&name, &crate::model::conventions::PERL_SPELLINGS).is_some()
        {
            return;
        }
        self.add_symbol(
            name.clone(),
            SymKind::Variable,
            span,
            span,
            SymbolDetail::Variable { sigil, decl_kind: DeclKind::PackageWide, initializer: crate::model::file_analysis::Initializer::Opaque, keys_of: None },
        );
        self.add_ref(RefKind::Variable, span, name, AccessKind::Declaration);
    }

    /// Walk a `use Class::Tiny ...` node's args for attribute names, handling
    /// the qw-list, hashref, and combined (`qw(a), { b => ... }`) shapes. The
    /// combined form nests both arg shapes under a `list_expression`, so recurse.
    pub(super) fn collect_class_tiny_attrs(&self, node: Node<'a>, names: &mut Vec<(KnownText, Span)>) {
        for i in 0..node.named_child_count() {
            let Some(child) = node.named_child(i) else { continue };
            match crate::cst::literal_shape(child) {
                Some(LiteralShape::Qw) => self.extract_qw_word_spans(child, names),
                Some(LiteralShape::HashRef) => self.extract_class_tiny_hash_keys(child, names),
                Some(LiteralShape::List) => self.collect_class_tiny_attrs(child, names),
                _ => {}
            }
        }
    }

    /// Collect the KEYS of a Class::Tiny hashref-form `use` (`{ a => $def, ... }`)
    /// as attribute names. Only every other element is a key; the value after
    /// each (default scalar / coderef) is skipped. The grammar nests trailing
    /// pairs as a right-leaning `list_expression`, so recurse into those.
    pub(super) fn extract_class_tiny_hash_keys(&self, node: Node<'a>, names: &mut Vec<(KnownText, Span)>) {
        let elems = crate::cst::list_elements(crate::cst::literal_body(node));
        for item in crate::cst::pair_items(&elems, crate::cst::Spreads::AsElements, self.source) {
            let key = match item {
                crate::cst::PairItem::Pair(k, _) | crate::cst::PairItem::Dangling(k) => k,
                crate::cst::PairItem::Spread(_) => continue,
            };
            let key = match key {
                crate::cst::Element::Node(key) => key,
                crate::cst::Element::Word { text, span, .. } => {
                    names.push((text, span));
                    continue;
                }
            };
            match key.kind_of() {
                Kind::StringLiteral | Kind::InterpolatedStringLiteral => names.extend(crate::cst::string_value(key, self.source)),
                _ => names.extend(KnownText::word(key, self.source).map(|word| (word, node_to_span(key)))),
            }
        }
    }

    /// A ref to `module`'s sub from each entry of an import list that names
    /// one. A selector (`:tag`), a variable or an argument of the module's
    /// `import` (`"1.02"`) names no sub, and earns none (rule #7).
    fn add_import_name_refs(&mut self, module: &str, words: Vec<(KnownText, Span)>) {
        use crate::model::conventions::{import_entry, is_variable_or_glob_spelling, ImportEntry};
        for (entry, mut span) in words {
            let ImportEntry::Name(name) = import_entry(&entry) else { continue };
            if is_variable_or_glob_spelling(name) {
                continue;
            }
            // `&foo` is the sub `foo`: the ref covers the name.
            span.start.column += entry.len() - name.len();
            self.add_bound_ref(
                RefKind::FunctionCall,
                span,
                name.to_string(),
                AccessKind::Read,
                Some(crate::model::file_analysis::RefBinding::Function { package: module.to_string() }),
            );
        }
    }

    /// A row for an `import` run by something other than a `use` line.
    pub(super) fn push_import_row<'w>(&mut self, module: &str, package: Option<String>, words: impl Iterator<Item = &'w str>, span: Span) {
        let names = words.map(|word| ImportedSymbol::same(crate::model::conventions::exported_name(word).unwrap_or(word))).collect();
        let package = package.unwrap_or_else(|| self.import_scope_at(span.start).package().to_string());
        self.imports.push(Import::new(module.to_string(), names, span, package));
    }

    /// `Foo->import(LIST)`, which is what `use Foo LIST` runs once `Foo` is
    /// loaded. `call` is the whole call, `class` its invocant, `list` its
    /// arguments. A list that can't be read may ask for any exported name,
    /// which is what a bare `use` stands for here.
    pub(super) fn record_import_call(&mut self, call: Node<'a>, class: Node<'a>, list: Option<Node<'a>>) {
        let class: Option<String> = match class.kind_of() {
            Kind::Bareword | Kind::Package | Kind::Function => class.utf8_text(self.source).ok().map(str::to_string),
            _ => crate::cst::string_value(class, self.source).map(|(name, _)| name.into()),
        };
        let Some(module) = class.filter(|c| self.current_package.as_deref() != Some(c)) else { return };
        let words = list.map_or(Some(vec![]), |list| self.import_arguments(list)).unwrap_or_default();
        self.push_import_row(&module, None, words.iter().map(|(word, _)| &**word), node_to_span(call));
        self.add_import_name_refs(&module, words);
    }

    /// Value-taking core of `use` handling. Shared by real source uses
    /// (`visit_use`) and plugin-emitted `EmitAction::SyntheticUse`. Both
    /// callers route through here so framework mode, package_uses,
    /// Import / Module symbol emission, and the on_use plugin re-dispatch
    /// happen identically — there is no `synthetic: bool` branch inside.
    ///
    /// `node` is `Some` when the call originated from a real CST node and
    /// `None` for synthetic. The only thing it gates is source-positioned
    /// ref emission (parent `PackageRef`s, qw-import `FunctionCall`s,
    /// `use constant` accumulation, the qw-close-paren completion anchor)
    /// — there's no source span to attach those to when the use was
    /// synthesized, so they're skipped. Everything else (the Module
    /// symbol, package_uses, framework_modes, package_parents, the
    /// `Import` entry, plugin dispatch) runs uniformly.
    ///
    /// `synthesized_by` is `Some(plugin_id)` for synthetic uses — the
    /// emitting plugin's id rides through to the Module symbol's
    /// `Namespace::Framework { id }` tag, so `--dump-package` / outline
    /// / completion filters can distinguish "this `use Moo` came from
    /// the user's source" from "this `use Moo` came from the
    /// `co-base` kit plugin reacting to `use Co::Base -Class`". `None`
    /// leaves the Module on the default `Namespace::Language`, matching
    /// every literal `use` line's symbol tagging.
    ///
    /// When a kit chains (`co-base` plugin emits `SyntheticUse "Moo"`,
    /// then the bundled `moo` plugin reacts to it via on_use), the
    /// Module symbol carries the OUTER emitter's id (`co-base`). The
    /// inner emissions get their own emitter's namespace through the
    /// regular `apply_emit_action` path.
    ///
    /// Dedup gate: `(span, current_package, module, raw_args, imports)`
    /// is the work identity. A second real `use Moo;` at a different
    /// span still re-runs (distinct source statements are distinct work);
    /// a SyntheticUse cycle (kit plugin reacting to its own emission,
    /// re-firing with the SAME propagated span) short-circuits here.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn process_use(
        &mut self,
        module_name: String,
        raw_args: Vec<String>,
        imports: Vec<String>,
        args: Vec<plugin::ArgInfo>,
        negated: bool,
        span: Span,
        module_name_span: Span,
        node: Option<Node<'a>>,
        synthesized_by: Option<String>,
    ) {
        let key = (
            span,
            self.current_package.clone(),
            module_name.clone(),
            raw_args.clone(),
            imports.clone(),
        );
        if !self.use_dedup.insert(key) { return; }

        // Module symbol gets the synthesizing plugin's namespace tag
        // when this is a SyntheticUse — that's the channel `--dump-package`
        // / outline / completion already use to surface "this came from
        // plugin X". For literal source `use`, default `Namespace::Language`.
        let module_ns = match &synthesized_by {
            Some(id) => Namespace::framework(id.clone()),
            None => Namespace::Language,
        };
        self.add_symbol_ns(
            module_name.clone(),
            SymKind::Module,
            span,
            module_name_span,
            SymbolDetail::None,
            module_ns,
        );

        // The module name is a package reference: goto-def on `File::Copy` in
        // `use File::Copy;` should reach the external `.pm`, not self-reference
        // (rule #7 — every meaningful token gets a ref; `find_definition` first
        // looks for a ref at the cursor, else falls back to `symbol_at`, which
        // would return this very Module symbol's own span). The cross-file
        // PackageRef resolver (symbols.rs) maps the name to its file; an
        // in-file package resolves locally via `find_package_or_class_in`; a
        // pragma that resolves to neither is an honest no-jump. Only for real
        // source — a synthetic `use` has no name span to anchor on.
        if node.is_some() {
            self.add_ref(
                RefKind::PackageRef,
                module_name_span,
                module_name.clone(),
                AccessKind::Read,
            );
        }

        // Track uses per-package so `Trigger::UsesModule` matches.
        // Populated before any plugin-dispatch site reads it.
        if let Some(pkg) = self.current_package.as_ref().cloned() {
            self.package_uses
                .entry(pkg.clone())
                .or_default()
                .push(module_name.clone());
            // Role verdict: base engines ∪ plugin-declared makers.
            // Shared with SyntheticUse, so kit chains (`use GenericCo::Role`
            // → SyntheticUse "Moo::Role") mark through either hop.
            if self.role_maker_modules.contains(&module_name) {
                self.role_packages.insert(pkg);
            }
        }

        // Detect framework mode from use statements. Moo-family `has`
        // semantics are manifest-declared (`framework_mode_makers()` in
        // frameworks/moo.rhai — module → flavor + exported keyword surface;
        // rule #8/#10: the plugin owns the module vocabulary, core holds no
        // list). Shared with SyntheticUse, so kit chains grant mode through
        // either hop. Mojo::Base stays a structural arm — its OO-ness is
        // decided by `-base`/parent args, not a name match.
        // The keywords the `use` installs, by the module that installs them:
        // a row of their own after the statement's.
        let mut installed: Option<(String, String, Vec<String>)> = None;
        if let Some(pkg) = self.current_package.as_ref().cloned() {
            if let Some(grant) = self.framework_mode_modules.get(&module_name).cloned() {
                self.framework_modes.insert(pkg.clone(), grant.mode);
                installed = Some((module_name.clone(), pkg.clone(), grant.imports));
                for alias in grant.inputs {
                    let from = HashKeyOwner::named_input(Some(pkg.clone()), alias.from).with_slot(alias.slot);
                    let to = HashKeyOwner::named_input(Some(pkg.clone()), alias.to);
                    if !self.input_aliases.iter().any(|(f, _)| *f == from) {
                        self.input_aliases.push((from, to));
                    }
                }
                if let Some(option) = grant.ctor_key_option {
                    self.ctor_key_options.insert(pkg.clone(), option);
                }
                if let Some(fills) = grant.fills {
                    self.fill_options.insert(pkg.clone(), fills);
                }
                if let Some(base) = grant.base {
                    self.constructor_runners.insert(pkg.clone(), base.clone());
                    self.framework_bases.insert(pkg, base);
                }
            } else if module_name == "Mojo::Base" {
                // OO-ness is decided by `-base` or a parent-class arg, NOT by
                // `-strict` — `-base` implies strict, and `use Mojo::Base
                // -base, -strict` (redundant but legal) is still a class. The
                // package IS-A its parents (or Mojo::Base for `-base`), so
                // `tap` / `attr` / `new` resolve through the inheritance walk.
                let mut parents: Vec<String> = raw_args.iter()
                    .filter(|s| !s.starts_with('-'))
                    .cloned()
                    .collect();
                let has_base = raw_args.iter().any(|a| a == "-base");
                if has_base {
                    parents.push("Mojo::Base".to_string());
                }
                if !parents.is_empty() {
                    installed = Some(self.apply_mojo_base_mode(pkg, parents, node));
                }
            } else if raw_args.iter().any(|a| a == "-base") {
                // `use Mojo::EventEmitter -base` / any `use X -base`: X becomes a
                // parent AND the package inherits Mojo::Base's `has`/`attr`/`tap`/
                // `new` (the `-base` flag is Mojo::Base's "inherit from me" sugar).
                installed = Some(self.apply_mojo_base_mode(pkg, vec![module_name.clone()], node));
            }
        }

        // `use parent 'Foo'` names a class, and brings in no sub `Foo`.
        let class_slot = crate::model::conventions::PERL_CONVENTIONS.class_slot(&module_name);
        if let Some(slot) = class_slot {
            if let Some(pkg) = self.current_package.clone() {
                let parents: Vec<String> = imports.iter()
                    .filter(|word| slot.names_class(word))
                    .cloned()
                    .collect();
                if !parents.is_empty() {
                    if let Some(node) = node {
                        for (class, span) in self.argument_words(node).into_iter().filter(|(c, _)| parents.iter().any(|p| **p == **c)) {
                            self.add_ref(RefKind::PackageRef, span, class.to_string(), AccessKind::Read);
                        }
                    }
                    self.package_parents.extend(pkg, parents);
                }
            }
        }

        // Accumulate constant values: use constant NAME => 'val' / qw(a b).
        // Gated on `Some(node)`: the accumulator scans the CST for the
        // value side of the fat-comma pair, so a synthetic
        // `SyntheticUse "constant"` can't populate the constant table
        // (there's no source to scan). This is the one observable
        // axis where synthetic doesn't match a literal — kit plugins
        // that need to inject constants should request a dedicated
        // `EmitAction::ConstantString { name, values }` rather than
        // routing it through SyntheticUse. See `EmitAction::SyntheticUse`
        // doc for the limitation context.
        if module_name == "constant" {
            if let Some(node) = node {
                self.accumulate_use_constant(node);
            }
        }

        let qw_close_paren = node.and_then(|n| self.find_qw_close_position(n));

        // Emit FunctionCall refs for imported symbol names (for goto-def on import args).
        // These refs pin to the module being imported from — the qw list
        // IS the authoritative source. Synthetic uses skip this — there's
        // no source span for the imported names to live on.
        if class_slot.is_none() {
            if !imports.is_empty() {
                if let Some(node) = node {
                    self.add_import_name_refs(&module_name, self.argument_words(node));
                }
            }
        }
        // Base spec: every `qw(a b)` / string-list name is a same-name import.
        // The `name => { -as => 'local' }` rename form (Sub::Exporter /
        // Exporter::Tiny / Exporter `-as`) overrides matching entries with the
        // renamed local→remote binding so goto-def on the local name reaches the
        // origin sub and references bridge the rename.
        let mut imported_symbols: Vec<ImportedSymbol> = imports
            .iter()
            .filter(|_| class_slot.is_none())
            .map(|n| ImportedSymbol::same(crate::model::conventions::exported_name(n).unwrap_or(n)))
            .collect();
        let mut empty_import = false;
        if let Some(node) = node {
            for (local, remote, alias_span, remote_span) in self.extract_as_renames(node) {
                // The `-as` arg already appears as a bare name in `imports`
                // (the origin) and a string in the hashref (the local); drop
                // both flat entries and replace with the renamed binding.
                imported_symbols.retain(|s| s.local_name != remote && s.local_name != local);
                // Two distinct rename identities:
                //   * the remote-name token IS the source sub — pin it to the
                //     exporting module so renaming `Module::remote` rewrites it.
                //   * the local alias is a binding in the CONSUMING package —
                //     pin it there so it renames with its local calls (which
                //     `call_package` also keys to this package), never
                //     touching the exporter's symbols.
                if class_slot.is_none() {
                    self.add_bound_ref(
                        RefKind::FunctionCall,
                        remote_span,
                        remote.clone(),
                        AccessKind::Read,
                        Some(crate::model::file_analysis::RefBinding::Function {
                            package: module_name.clone(),
                        }),
                    );
                    self.add_bound_ref(
                        RefKind::FunctionCall,
                        alias_span,
                        local.clone(),
                        AccessKind::Read,
                        self.current_package
                            .clone()
                            .map(|package| crate::model::file_analysis::RefBinding::Function { package }),
                    );
                }
                imported_symbols.push(ImportedSymbol::renamed(local, remote));
            }
            // `use Foo ();` / `use Foo qw();`: a list with nothing in it calls
            // no `import`, where `use Foo;` brings the defaults.
            empty_import = crate::cst::argument_list(node).is_some_and(|list| crate::cst::is_empty_list(list, self.source));
        }
        let package = self.import_scope_at(span.start).package().to_string();
        self.imports.push(
            Import::new(module_name.clone(), imported_symbols, span, package)
                .with_qw_close(qw_close_paren)
                .binding_nothing(empty_import || class_slot.is_some()),
        );
        // `use Moose;` binds as if it were written `use Moose qw(has extends …)`.
        if let Some((module, package, keywords)) = installed.filter(|(_, _, k)| !k.is_empty()) {
            self.push_keyword_row(module, keywords, span, package);
        }

        // Plugin dispatch for use-statements. Mojolicious::Lite
        // autoimports a verb set (`get`, `post`, `helper`, ...) —
        // the plugin emits `Import` actions pointing at the real
        // source module so hover/gd/sig-help flow through the
        // existing imported-function resolution path. Re-entered
        // (without distinction) when a plugin emits SyntheticUse;
        // `use_dedup` breaks any cycle.
        // An empty list runs no `import`, and what a plugin states is what one
        // does.
        if !self.plugins.is_empty() && !empty_import {
            let ctx = plugin::UseContext {
                module_name,
                args: std::sync::Arc::new(args),
                negated,
                current_package: self.current_package.clone(),
                span,
            };
            self.dispatch_use_plugins(ctx);
        }
    }

    /// Accumulate `use constant NAME => value` into the constant table and
    /// register each declared constant as a local Sub symbol.
    ///
    /// Three source shapes:
    ///   * scalar form `use constant NAME => VAL` → `list_expression`
    ///     child whose first named entry is the name, rest the value.
    ///   * block form `use constant { A => 1, B => 2 }` →
    ///     `anonymous_hash_expression` wrapping a flat name/value list.
    ///   * a lone name `use constant NAME;` → the empty list.
    ///
    /// `constant`-declared names are package-global subs (no params), so emitting a `Sub` symbol satisfies
    /// goto-def and silences the unresolved-function hint at every
    /// same-file callsite.
    pub(super) fn accumulate_use_constant(&mut self, node: Node<'a>) {
        for i in 0..node.child_count() {
            let child = match node.child(i) {
                Some(c) if c.is_named() => c,
                _ => continue,
            };
            match crate::cst::literal_shape(child) {
                Some(LiteralShape::List) => {
                    self.accumulate_constant_pair(child);
                    return;
                }
                Some(LiteralShape::HashRef) => {
                    self.accumulate_constant_block(child);
                    return;
                }
                // `use constant DEBUG;` — a name with no value.
                _ if matches!(child.kind_of(), Kind::Bareword | Kind::StringLiteral | Kind::InterpolatedStringLiteral) => {
                    self.accumulate_constant_pair(child);
                    return;
                }
                _ => {}
            }
        }
    }

    /// Scalar `use constant`: first named entry is the name, the rest is
    /// the value side (extracted into the constant table), nothing where the
    /// name stands alone.
    pub(super) fn accumulate_constant_pair(&mut self, list: Node<'a>) {
        let mut name: Option<(KnownText, Node)> = None;
        let mut pair_values = Vec::new();
        let mut entries = Vec::new();
        for c in crate::cst::list_elements_or_self(list) {
            match &name {
                // The name is a bareword or a constant string:
                // `use constant 'X' => 1` declares `X` like `use constant X => 1`.
                None => {
                    if let Some(text) = self.extract_node_string(c) {
                        name = Some((text, c));
                    }
                }
                Some(_) if crate::cst::is_empty_list(c, self.source) => {}
                Some(_) => {
                    let values = self.known_names(c);
                    if !values.is_empty() {
                        pair_values.extend(values);
                    }
                    entries.push(self.list_entry(c));
                }
            }
        }
        if let Some((n, name_node)) = name {
            self.write_constant(&n, list, Some(pair_values));
            let sub = self.register_constant_symbol(&n, node_to_span(name_node));
            self.return_constant_value(sub, &n, entries, node_to_span(list));
        }
    }

    /// Block `use constant { ... }`: a flat pair list of name/value entries.
    /// Register every name as a Sub symbol and accumulate string values keyed
    /// by name. The separator is irrelevant — `{ A => 1 }` and `{ 'A', 1 }` are
    /// the same positional sequence (autoquoting a bareword key changes its CST
    /// node, not its role), so names come from `extract_node_string` (bareword
    /// *or* quoted string), never from a `=>`-presence gate.
    ///
    /// A `qw` list among the entries contributes its words as entries
    /// (`{ A => 1, qw/B 2 C 3/ }` declares `A`, `B` and `C`, each word its
    /// own declaration span), and a flattening element (`@list`, `%$h`) is
    /// skipped as one unit, so the pairs after it stay aligned.
    pub(super) fn accumulate_constant_block(&mut self, hash: Node<'a>) {
        let mut decls: Vec<(KnownText, Span, Vec<KnownText>, Option<ListEntry>)> = Vec::new();
        for item in crate::cst::pair_units(hash, self.source) {
            let (key, value) = match item {
                crate::cst::PairItem::Pair(k, v) => (k, Some(v)),
                crate::cst::PairItem::Dangling(k) => (k, None),
                crate::cst::PairItem::Spread(_) => continue,
            };
            let name = match key {
                crate::cst::Element::Node(n) => self.extract_node_string(n).map(|t| (t, node_to_span(n))),
                crate::cst::Element::Word { text, span, .. } => Some((text, span)),
            };
            let returns = value.as_ref().map(|value| {
                if let crate::cst::Element::Node(v) = value {
                    self.emit_expr_witness(*v);
                }
                ListEntry { value: WitnessAttachment::Expr(self.element_value_span(value)), gives: EntryGives::One }
            });
            let values = match value {
                Some(crate::cst::Element::Node(v)) => self.known_names(v),
                Some(crate::cst::Element::Word { text, .. }) => vec![text],
                None => Vec::new(),
            };
            if let Some((name, span)) = name {
                decls.push((name, span, values, returns));
            }
        }
        for (name, span, values, returns) in decls {
            let sub = self.register_constant_symbol(&name, span);
            if let Some(value) = returns {
                self.return_constant_value(sub, &name, vec![value], span);
            }
            self.write_constant(&name, hash, Some(values));
        }
    }

    /// Record a value-position bareword (`throw_io;`, `MAX_RETRIES`,
    /// `Pkg::NAME`, `STDERR`) as a `RefKind::Bareword`, pinned as
    /// `throw_io()` would be. Whether it calls is resolution's answer, with
    /// the index (`FileAnalysis::resolved_kind`).
    pub(super) fn visit_const_usage(&mut self, node: Node<'a>) {
        let name = match node.utf8_text(self.source) {
            Ok(t) => t,
            Err(_) => return,
        };
        // A name slot's ref belongs to its own visitor
        // (`visit_function_call`, `visit_sub`, …).
        if crate::cst::is_name_slot(&self.syntax, node) {
            return;
        }
        // A fully-qualified value-position bareword (`URI::HAS_RESERVED_...`)
        // names a constant sub in another package. Mirror the FQ function-call
        // ref shape so it resolves cross-file to that sub: `target_name` keeps
        // the full path, the `Function` binding = the qualifier, span = bare tail
        // (narrowest renamable token, rule #7).
        //
        // BUT the method-invocant slot DOES reach this arm — `Foo::Bar->new`
        // recurses the `Foo::Bar` bareword via visit_method_call's children.
        // That's a class name, not a constant call; skip it (visit_method_call
        // already emits the PackageRef for the invocant). Without this guard,
        // references/rename on a sub `Bar` in package `Foo` wrongly matched the
        // `Foo::Bar->new` class invocant.
        if let Some(parent) = self.syntax.parent(node) {
            if parent.is(Kind::MethodCallExpression)
                && parent.field(Field::Invocant).map(|i| i.id()) == Some(node.id())
            {
                return;
            }
        }
        self.note_bareword(node, name);
    }

    /// The `Bareword` ref of the word `name` at `node`.
    pub(super) fn note_bareword(&mut self, node: Node<'a>, name: &str) {
        if let (Some(qualifier), _) = crate::model::file_analysis::split_qualified(name, &crate::model::conventions::PERL_SPELLINGS) {
            self.add_qualifier_ref(node, name);
            let ref_span = fq_tail_span(node, name);
            self.add_bareword_ref(
                ref_span,
                name.to_string(),
                Some(crate::model::file_analysis::RefBinding::Function {
                    package: qualifier.to_string(),
                }),
            );
            return;
        }
        if self.current_package.is_none() {
            return;
        }
        // The word is recorded whether or not anything is declared yet — a
        // sub a plugin pattern declares, one another file declares, one a
        // bare `use` exports — and whether it is a call, and of what, is
        // resolution's answer, with the index.
        self.add_bareword_ref(node_to_span(node), name.to_string(), None);
    }

    /// Register a single `use constant` name as a parameterless Sub symbol.
    pub(super) fn register_constant_symbol(&mut self, name: &str, span: Span) -> SymbolId {
        if let Some(pkg) = self.current_package.clone() {
            self.declared_constants.entry(pkg).or_default().insert(name.to_string());
        }
        self.add_symbol(
            name.to_string(),
            SymKind::Sub,
            span,
            span,
            SymbolDetail::Sub {
                params: Vec::new(),
                is_method: false,
                doc: None,
                opaque_return: false,
                is_constant: true,
                lexical: false,
                returns_own_keys: false,
                installs: None,
                prototype: None,
            },
        )
    }

    /// A constant returns what it was declared with, on the same lane as a
    /// written `return`. Several values come back as their count where one
    /// is asked for; one that is itself a list (`=> @names`) may hold one
    /// value or many, and then nothing says which it gives.
    ///
    /// Each value was made once, and every caller is handed that one: whoever
    /// calls the constant may write to the hash or list it refers to
    /// (`use constant cache => {}; cache->{x} = 1`), so it reads as a place
    /// whose writes are not all in sight.
    fn return_constant_value(&mut self, sub: SymbolId, name: &str, mut entries: Vec<ListEntry>, span: Span) {
        let package = self.current_package.clone().unwrap_or_else(|| "main".to_string());
        let place = Place::variable(Binding::Package(package, name.to_string()));
        for entry in &mut entries {
            let WitnessAttachment::Expr(of) = entry.value else { continue };
            // A list the constant copied: what it was copied from may change,
            // the constant's own does not.
            if entry.gives == EntryGives::List {
                continue;
            }
            let held = WitnessAttachment::Join { place: Box::new(place.clone()), of, role: JoinRole::WritesOpen };
            let value = std::mem::replace(&mut entry.value, held.clone());
            self.push_witness(Witness {
                attachment: held,
                source: WitnessSource::Builder("constant_value".into()),
                payload: WitnessPayload::Edge(value),
                span: of,
            });
        }
        let (value, reads) = match entries.as_slice() {
            [] => return self.push_return_undef_arm(sub, span, crate::model::witnesses::tags::UndefArm::EmptyList, ArmRuns::always()),
            [ListEntry { value, gives: EntryGives::One | EntryGives::Call | EntryGives::OneIfReached }] => {
                (WitnessPayload::Edge(value.clone()), ScalarReads::Value)
            }
            [_] => (WitnessPayload::Tuple(entries), ScalarReads::Unknown),
            _ => (WitnessPayload::Tuple(entries), ScalarReads::Count),
        };
        self.push_return_arm(sub, span, value, ArmRuns { reads, ..ArmRuns::always() });
    }

    /// `require Foo::Bar;` — the bareword module form. Emits the same
    /// `PackageRef` the `use` path emits (rule #7: goto-def reaches the
    /// module's file, references count the load site) plus an `Import`
    /// row that binds nothing (`empty_import`, the `use Foo ()` shape —
    /// `require` never calls `import`) so on-demand @INC resolution
    /// sees the module like any `use`. No `package_uses` entry: a
    /// runtime `require` grants no compile-time keyword surface, so
    /// framework/plugin `UsesModule` triggers must not fire. `require
    /// VERSION` is a different node kind (`require_version_expression`)
    /// and never reaches here; any other operand is a path
    /// (`record_file_load`).
    pub(super) fn visit_require(&mut self, node: Node<'a>) {
        let Some(operand) = node.named_child(0) else { return };
        if !operand.is(Kind::Bareword) {
            self.record_file_load(operand);
            self.queue_children(node);
            return;
        }
        let Ok(name) = operand.utf8_text(self.source) else { return };
        self.add_ref(
            RefKind::PackageRef,
            node_to_span(operand),
            name.to_string(),
            AccessKind::Read,
        );
        let package = self.import_scope_at(node.start_position()).package().to_string();
        self.imports.push(
            Import::new(name.to_string(), vec![], node_to_span(node), package).binding_nothing(true),
        );
    }

    /// `do PATH` / `require PATH`: the file run, as far as the path is
    /// spelled. Which file that is, is the reader's question.
    pub(super) fn record_file_load(&mut self, path: Node<'a>) {
        let package = self.import_scope_at(path.start_position()).package().to_string();
        let span = node_to_span(path);
        for path in self.string_patterns(path) {
            self.file_loads.push(FileLoad { path, package: Some(package.clone()), span, runs: Default::default() });
        }
    }

    /// Says of each load the file writes whether it runs whenever the file
    /// does. Asked once the walk is over: a plugin may say only then that a
    /// callback runs where it is written.
    /// TODO(load-after-last): one past a `last` out of a bare block counts as
    /// always run.
    pub(super) fn settle_load_runs(&mut self) {
        // A `return` of the file's own hands control back to its loader,
        // which goes on without what is loaded past it.
        let returned = self
            .syntax
            .file_nodes_of_kind(&[Kind::ReturnExpression])
            .into_iter()
            .map(|n| n.ts())
            .find(|n| self.returns_from(*n).is_none())
            .map(|n| n.start_position());
        let mut branches = Vec::new();
        let mut runs = |span: Span| {
            let Some(at) = self.syntax.covering(span.start, span.end) else { return LoadRuns::Maybe };
            let around = std::iter::successors(Some(at), |n| n.up());
            for n in around {
                match n.kind_of() {
                    // Run as the file is compiled, whatever stands around it.
                    Kind::UseStatement => {
                        let tests = n.ts().field(Field::Module).is_some_and(|m| m.utf8_text(self.source) == Ok("if"));
                        return if tests { LoadRuns::Maybe } else { LoadRuns::Always };
                    }
                    // Code in a string.
                    Kind::EvalExpression if n.ts().named().next().is_some_and(|c| !c.is(Kind::Block) && !c.is(Kind::Filename)) => return LoadRuns::Maybe,
                    _ => {}
                }
            }
            if returned.is_some_and(|r| r < span.start) {
                return LoadRuns::Maybe;
            }
            super::control::load_runs(self.syntax, self.control_roles(), at.ts(), |stmt| {
                let known = branches.iter().position(|b| *b == stmt);
                known.unwrap_or_else(|| {
                    branches.push(stmt);
                    branches.len() - 1
                }) as u16
            })
        };
        let of_imports: Vec<LoadRuns> = self.imports.iter().map(|i| runs(i.span)).collect();
        let of_files: Vec<LoadRuns> = self.file_loads.iter().map(|l| runs(l.span)).collect();
        self.imports.set_runs(of_imports);
        self.file_loads.iter_mut().zip(of_files).for_each(|(l, runs)| l.runs = runs);
        self.file_loads.append(&mut self.may_loads);
    }

    /// Flatten a DSL call's args to `(name, span)` for the `list` projection.
    /// Like [`Self::extract_string_list`], but an `autoquoted_bareword` is a
    /// grammar-certified fat-comma key: its value IS its text, never a
    /// constant lookup. The rule isn't pushed into `cst::string_list` itself —
    /// that unmasks a use-import bug; see ROADMAP.
    pub(super) fn extract_arg_name_list(&self, node: Node<'a>) -> Vec<(KnownText, Span)> {
        crate::cst::string_list(node, self.source, &mut |n| match n.kind_of() {
            Kind::AutoquotedBareword => KnownText::word(n, self.source).map(|w| (w, node_to_span(n))).into_iter().collect(),
            _ => self.fold_list_item(n),
        })
    }

    /// Emit refs for the strings a call or a `use` line hands over, those in
    /// `filter` only.
    pub(super) fn emit_refs_for_strings(
        &mut self,
        node: Node<'a>,
        filter: &std::collections::HashSet<&str>,
        ref_kind: RefKind,
        binding: Option<crate::model::file_analysis::RefBinding>,
    ) {
        for (text, span) in self.argument_words(node) {
            if filter.contains(&*text) {
                self.add_bound_ref(ref_kind.clone(), span, text.into(), AccessKind::Read, binding.clone());
            }
        }
    }

    pub(super) fn extract_qw_word_spans(&self, qw_node: Node<'a>, results: &mut Vec<(KnownText, Span)>) {
        crate::cst::qw_word_spans(qw_node, self.source, results)
    }

    pub(super) fn find_qw_close_position(&self, node: Node<'a>) -> Option<Point> {
        for i in 0..node.child_count() {
            if let Some(child) = node.child(i) {
                if child.is(Kind::QuotedWordList) {
                    let end = child.end_position();
                    return Some(Point::new(end.row, end.column.saturating_sub(1)));
                }
            }
        }
        None
    }

    /// CG-3a: when a foreach list is a call to a SAME-FILE sub whose body is a
    /// literal qw/list return, fold that sub's literal return into name(s). The
    /// loop var then constant-folds and downstream glob synthesis (`*$tag = sub`)
    /// installs one symbol per name. Returns empty for anything not a
    /// literal-returning local sub (cross-file callee, computed return, no
    /// match) — the "don't fabricate" boundary; the loop var stays dynamic.
    ///
    /// Tree-walk (rule #1): ascends `call_node` to the file root, scans
    /// top-level `subroutine_declaration_statement`s for the called name. No
    /// symbol-table lookup because the callee may be declared after the loop in
    /// source order (CGI.pm: `_all_html_tags` is defined further down).
    pub(super) fn fold_local_sub_literal_return(&self, call_node: Node<'a>) -> Vec<KnownText> {
        let fname = match call_node.kind_of() {
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
                call_node.field(Field::Function)
            }
            _ => return vec![],
        };
        let Some(fname) = fname else { return vec![] };
        // Bare callee name only — `&Pkg::foo()` / computed callees are not
        // same-file literal subs we can statically fold.
        if fname.named_child_count() != 0 {
            return vec![];
        }
        let Ok(name) = fname.utf8_text(self.source) else { return vec![] };
        if name.is_empty() {
            return vec![];
        }

        let Some(root) = self.syntax.root_of(call_node) else { return vec![] };
        let Some(body) = self.find_local_sub_body(root, name) else { return vec![] };
        self.literal_list_return_names(body)
    }

    /// Find a sub's `body` block by name anywhere under `root`. When the name
    /// is declared more than once, the declaration that closes last wins (an
    /// enclosing sub over one nested in it) — redefinition of a qw-returning
    /// helper is not a shape we model, so this only has to be deterministic.
    pub(super) fn find_local_sub_body(&self, root: Node<'a>, name: &str) -> Option<Node<'a>> {
        let root = self.syntax.lift(root)?;
        root.descendants_of_kind(SUB_DECLARATION_KINDS)
            .filter(|n| {
                n.ts().field(Field::Name).and_then(|t| t.utf8_text(self.source).ok())
                    == Some(name)
            })
            .max_by_key(|n| (n.subtree().end, std::cmp::Reverse(n.subtree().start)))
            .and_then(|n| n.ts().field(Field::Body))
    }

    /// Extract the literal name list a sub body returns, when its tail/return
    /// expression is a literal list (`return qw(...)`, `return ('a','b')`, a
    /// bare trailing `qw(...)` / list). Empty if the body does anything beyond a
    /// literal list (computed, conditional, interpolated-with-unknown-vars).
    pub(super) fn literal_list_return_names(&self, body: Node<'a>) -> Vec<KnownText> {
        // The return source is either an explicit `return EXPR` or the body's
        // tail expression statement. Probe each statement; a `return_expression`
        // anywhere is authoritative, else the last expression_statement.
        let mut return_expr: Option<Node<'a>> = None;
        let mut tail_expr: Option<Node<'a>> = None;
        for i in 0..body.named_child_count() {
            let Some(stmt) = body.named_child(i) else { continue };
            if stmt.is(Kind::ExpressionStatement) {
                if let Some(inner) = stmt.named_child(0) {
                    if inner.is(Kind::ReturnExpression) {
                        return_expr = Some(inner);
                    } else {
                        tail_expr = Some(inner);
                    }
                }
            }
        }
        let source = return_expr.or(tail_expr);
        let Some(source) = source else { return vec![] };
        let list_node = if source.is(Kind::ReturnExpression) {
            crate::cst::nth_element(source, 0)
        } else {
            Some(source)
        };
        let Some(list_node) = list_node else { return vec![] };
        match crate::cst::literal_shape(list_node) {
            Some(LiteralShape::Qw | LiteralShape::Str | LiteralShape::List) => {
                self.known_names(list_node)
            }
            _ => vec![],
        }
    }

    /// Extract `name => { -as => 'local' }` renames from a use statement's
    /// args. Returns `(local_name, remote_name)` pairs. Recognized by shape: a
    /// bareword/string `name` immediately followed by a hashref whose `-as`
    /// (or `as`) key names the local alias. Sub::Exporter / Exporter::Tiny /
    /// Exporter's `-as` all spell it this way, so one shape covers them.
    /// `(local_alias, remote_name, alias_span, remote_span)` for each
    /// `name => { -as => 'local' }` pair. The two spans are what make the
    /// renaming import navigable: `remote_span` (the `name` token) joins the
    /// SOURCE sub's rename; `alias_span` (the `-as` value) joins the local
    /// alias group (see `process_use`).
    pub(super) fn extract_as_renames(&self, node: Node<'a>) -> Vec<(String, String, Span, Span)> {
        let mut out = Vec::new();
        // The args live in a `list_expression` (multiple) or directly under the
        // use node. Walk every descendant list once, pairing a name token with
        // the following hashref.
        self.collect_as_renames(node, &mut None, &mut out);
        out
    }

    /// Recurse for `name => { -as => 'local' }` pairs. `pending_name` carries a
    /// just-seen bareword/string (+ its span) awaiting its hashref; when a
    /// hashref follows, its `-as` value becomes the local alias for that name.
    pub(super) fn collect_as_renames(
        &self,
        node: Node<'a>,
        pending_name: &mut Option<(String, Span)>,
        out: &mut Vec<(String, String, Span, Span)>,
    ) {
        for child in crate::cst::NodeExt::elements(&node) {
            match (crate::cst::literal_shape(child), child.kind_of()) {
                (Some(LiteralShape::HashRef), _) => {
                    if let Some((remote, remote_span)) = pending_name.take() {
                        if let Some((local, alias_span)) = self.extract_as_alias(child) {
                            out.push((local, remote, alias_span, remote_span));
                        }
                    }
                }
                (Some(LiteralShape::Str), _) | (None, Kind::AutoquotedBareword | Kind::Bareword) => {
                    let text = child.utf8_text(self.source).unwrap_or("");
                    let name = text.trim().trim_matches(|c| c == '\'' || c == '"').to_string();
                    // Skip option flags (`-as` appears at top level too in some
                    // forms) — only real names seed a pending rename.
                    if !name.is_empty() && !name.starts_with('-') {
                        // Content span for a quoted remote name; the whole token
                        // for a bareword (`beta`) — either way, just the name.
                        let span = if crate::cst::literal_shape(child) == Some(LiteralShape::Str) {
                            crate::cst::string_content_span(child)
                        } else {
                            node_to_span(child)
                        };
                        *pending_name = Some((name, span));
                    }
                }
                (Some(LiteralShape::List), _) => {
                    self.collect_as_renames(child, pending_name, out);
                }
                _ => {
                    *pending_name = None;
                }
            }
        }
    }

    /// Pull the local alias from a `{ -as => 'local' }` hashref: find the `-as`
    /// (or `as`) key and return its value as the local alias. Pairs positionally
    /// through the shared walker, so the plain-comma `{ '-as', 'local' }` spelling
    /// binds identically to the fat-comma form (`=>` is just an autoquoting comma).
    /// The key is matched on its *normalized text* (`-as` parses as a
    /// `unary_expression` wrapping `as` in the fat-comma form, a `string_literal`
    /// in the plain-comma form), never on a `=>` gate.
    pub(super) fn extract_as_alias(&self, hashref: Node<'a>) -> Option<(String, Span)> {
        // A key or value's text without its quotes or leading `-`.
        let text = |e: &crate::cst::Element<'a>| -> String {
            let raw = match e {
                crate::cst::Element::Node(n) => n.utf8_text(self.source).unwrap_or(""),
                crate::cst::Element::Word { text, .. } => text,
            };
            raw.trim().trim_matches(|c| c == '\'' || c == '"').trim_start_matches('-').to_string()
        };
        for (key, value) in crate::cst::pairs(hashref, self.source) {
            if text(&key) != "as" {
                continue;
            }
            let local = text(&value);
            if local.is_empty() {
                continue;
            }
            // Content span (inside the quotes) so rename rewrites just the
            // alias name, not `'renamed_beta'`.
            let span = match value {
                crate::cst::Element::Node(n) => crate::cst::string_content_span(n),
                crate::cst::Element::Word { span, .. } => span,
            };
            return Some((local, span));
        }
        None
    }

    /// Extract the import list from a use statement: each word with its
    /// span, and the qw close-paren position.
    pub(super) fn extract_use_import_list(&self, node: Node<'a>) -> (Vec<(KnownText, Span)>, Option<Point>) {
        let words = self.argument_words(node);
        if words.is_empty() {
            return (vec![], None);
        }
        (words, self.find_qw_close_position(node))
    }

    /// Classify an assignment LHS as an export package-variable, tolerating a
    /// package qualifier. Perl exporters write either the lexical-to-package
    /// `our @EXPORT` form or the fully-qualified `@Bugzilla::Error::EXPORT`
    /// form (Bugzilla, many CPAN modules). Both name the *same* package global;
    /// the qualifier is just an explicit spelling. Takes the assigned
    /// variable (`get_var_text_from_lhs`), strips the sigil, then compares the
    /// trailing identifier after the last `::` against the export-variable
    /// basename — so `@EXPORT`, `@Pkg::EXPORT`, `%Pkg::EXPORT_TAGS` all match
    /// without a per-package branch (rule #10).
    pub(super) fn export_var_basename(var: &str) -> Option<&'static str> {
        let no_sigil = var.strip_prefix('@').or_else(|| var.strip_prefix('%')).unwrap_or(var);
        match crate::model::file_analysis::split_qualified(no_sigil, &crate::model::conventions::PERL_SPELLINGS).1 {
            "EXPORT_OK" => Some("@EXPORT_OK"),
            "EXPORT" => Some("@EXPORT"),
            "EXPORT_TAGS" => Some("%EXPORT_TAGS"),
            _ => None,
        }
    }

    /// The real RHS expression of an assignment. tree-sitter-perl maps the
    /// `right` field to the opening `(` paren when the rvalue is parenthesized
    /// (`$w *= (EXPR)`, `my %h = ( ... )`), so descending the field directly
    /// walks a bare token and skips the entire rvalue (this dropped refs for
    /// any constant/variable inside a parenthesized RHS). When the field is an
    /// unnamed token, fall back to the assignment's last named child that
    /// isn't the `left` field — the parser keeps the rvalue as a sibling.
    pub(super) fn assignment_rhs(&self, node: Node<'a>) -> Option<Node<'a>> {
        let field = node.field(Field::Right);
        if let Some(f) = field {
            if f.is_named() {
                return Some(f);
            }
        }
        let left_id = node.field(Field::Left).map(|l| l.id());
        let mut rhs = None;
        for i in 0..node.named_child_count() {
            if let Some(c) = node.named_child(i) {
                if Some(c.id()) != left_id {
                    rhs = Some(c);
                }
            }
        }
        rhs
    }

    /// The package whose `@ISA` the array `var` (spelled at `at`) is, or
    /// `None` for any other array: `@ISA` / `our @ISA` in the package in
    /// force, `@Pkg::ISA` in `Pkg`.
    fn isa_package(&self, var: &str, at: Node<'a>) -> Option<String> {
        match self.binding_key_here(var, at.start_position()) {
            crate::model::file_analysis::Binding::Package(pkg, base) if crate::model::conventions::is_isa_var(&base) => Some(pkg),
            _ => None,
        }
    }

    /// Every write to a package's `@ISA` — assignment, `push`, `unshift`,
    /// `splice` — lands here, so each spelling extends the parents the same
    /// way. `target` is the array written (spelled `var`), `values` the
    /// list elements the write supplies. A value that does not fold to a
    /// class name (`push @ISA, $module`) marks the package's ancestry
    /// dynamic, so inheritance-dependent checks stay silent instead of
    /// trusting a partial list.
    pub(super) fn record_isa_write(&mut self, var: &str, target: Node<'a>, edit: IsaEdit, values: &[Node<'a>]) {
        let Some(pkg) = self.isa_package(var, target) else { return };
        let current = self.package_parents.get(&pkg).cloned().unwrap_or_default();
        let mut residue = false;
        let mut named: Vec<String> = Vec::new();
        for &value in values {
            let text = value.utf8_text(self.source).unwrap_or_default();
            // `@ISA = (@ISA, 'X')` reads the parents in hand, wherever they
            // came from (`use parent`, an earlier push), not just a folded
            // literal assignment.
            if value.is(Kind::Array) && self.isa_package(text, value).as_deref() == Some(pkg.as_str()) {
                named.extend(current.iter().cloned());
                continue;
            }
            if value.is(Kind::Scalar) {
                match self.resolve_constant_strings(text, value) {
                    Some(v) => named.extend(v.into_iter().map(String::from)),
                    None => residue = true,
                }
                continue;
            }
            // A call or any other computed element: its arguments are not
            // parents.
            let foldable = crate::cst::literal_shape(value).is_some()
                || matches!(value.kind_of(), Kind::Bareword | Kind::AutoquotedBareword | Kind::Array | Kind::MapGrepExpression);
            if !foldable {
                residue = true;
                continue;
            }
            let (v, r) = crate::cst::string_list_with_residue(value, self.source, &mut |n| self.fold_list_item(n));
            residue |= r;
            named.extend(v.into_iter().map(|(s, _)| s.into()));
        }
        let mut parents = match edit {
            IsaEdit::Assign => named,
            IsaEdit::Append => current.iter().cloned().chain(named).collect(),
            IsaEdit::Prepend => named.into_iter().chain(current.iter().cloned()).collect(),
            IsaEdit::Splice { offset, length } => match splice_range(current.len(), offset, length) {
                Some(range) => {
                    let mut out = current.clone();
                    out.splice(range, named);
                    out
                }
                // An offset we can't read removes we-don't-know-what.
                None => {
                    residue = true;
                    current.iter().cloned().chain(named).collect()
                }
            },
        };
        let mut seen = std::collections::HashSet::new();
        parents.retain(|p| seen.insert(p.clone()));
        if residue {
            self.package_parents.mark_dynamic(pkg.clone());
        }
        if parents != current && !(parents.is_empty() && !self.package_parents.contains_key(&pkg)) {
            self.package_parents.replace(pkg, parents);
        }
    }

    /// `walked` is the walk's stamp at the assignment (`walk_tick`).
    pub(super) fn visit_assignment(&mut self, node: Node<'a>, walked: u32) {
        let mut const_writes: Vec<(String, ConstFold<'a>)> = Vec::new();
        // Check for @ISA assignment: `our @ISA = (...)`
        if let Some(left) = node.field(Field::Left) {
            // The assigned variable, whatever declares it (`my`/`our`/
            // `state`/`local`); `None` for an element, glob or list target.
            let lhs_var = self.get_var_text_from_lhs(left).unwrap_or_default();
            let lhs_text = lhs_var.as_str();
            if let Some(rhs) = self.assignment_rhs(node) {
                // The right-hand side only: the left `@ISA` folds through
                // the constant table to an earlier package's parents.
                self.record_isa_write(lhs_text, left, IsaEdit::Assign, &crate::cst::list_elements_or_self(rhs));
            }

            // `our @EXPORT`, `@Pkg::EXPORT_OK`: one reader for every spelling.
            // `%EXPORT_TAGS` is folded where hash writes are kept.
            if let (Some(list), Some(rhs)) = (super::name_lists::ExportList::named(lhs_text), self.assignment_rhs(node)) {
                self.note_export_write(super::name_lists::ExportWrite::List(list, rhs));
            }

            for write in crate::cst::glob_writes(node, &|n| self.entry_gives(n)) {
                self.visit_glob_write(&write, node);
            }

            // Fold the write into the constant table. A plain write's fold is
            // computed now (the RHS reads the pre-write state) and bound after
            // the declaration is visited, so `my $m = …` keys the new `$m`,
            // not an outer one.
            if crate::cst::assign_op(node) != Some(crate::cst::AssignOp::Plain) {
                if lhs_text.starts_with('$') {
                    self.fold_compound_constant_string(lhs_text, node);
                } else if lhs_text.starts_with('@') {
                    self.write_constant(lhs_text, node, None);
                }
            } else if lhs_text.starts_with('%') {
                // `note_table_write` keeps it, once the declaration is visited.
            } else if !lhs_text.is_empty() {
                const_writes.push((lhs_var.clone(), self.plain_write_fold(lhs_text, node)));
            } else {
                // A list target (`($m, @l) = …`) has no element-wise fold, so
                // every variable it assigns loses its fold.
                for (var, _) in self.lhs_list_targets(left).unwrap_or_default() {
                    const_writes.push((var, ConstFold::Values(None)));
                }
            }
        }

        // Check for type inference from RHS
        if let Some(left) = node.field(Field::Left) {
            // A scalar declared holding the whole value, which may be read
            // out of storage (`stored_aliases`).
            let mut declared_scalar: Option<SymbolId> = None;
            if left.is(Kind::VariableDeclaration) {
                let first = self.symbols.len();
                self.visit_variable_decl(left);
                // A one-variable declaration owns the whole value; a list
                // declaration's targets each take a part of it.
                if self.symbols.len() == first + 1
                    && crate::cst::assign_op(node) == Some(crate::cst::AssignOp::Plain)
                {
                    if left.field(Field::Variable).is_some_and(|v| v.is(Kind::Scalar)) {
                        declared_scalar = Some(SymbolId(first as u32));
                    }
                    if let Some(right) = self.assignment_rhs(node) {
                        let init = self.initializer_of(right);
                        self.symbols.edit(SymbolId(first as u32), |s| {
                            if let SymbolDetail::Variable { initializer, .. } = s.detail {
                            *initializer = init;
                            }
                        });
                    }
                }
            }
            for (var, fold) in std::mem::take(&mut const_writes) {
                let at = node;
                match fold {
                    ConstFold::Literal(text, span) => self.write_constant_literal(&var, at, text, span),
                    ConstFold::Values(values) => self.write_constant(&var, at, values),
                    ConstFold::Partial(patterns) => self.write_partial_strings(&var, at, patterns),
                    ConstFold::Test(test) => self.write_constant_test(&var, at, test),
                    ConstFold::Callable(callable) => self.write_constant_callable(&var, at, callable),
                }
            }
            if let Some(rhs) = self.assignment_rhs(node).filter(|_| crate::cst::assign_op(node) == Some(crate::cst::AssignOp::Plain)) {
                self.note_table_write(left, node, rhs);
            }
            if let Some(right) = self.assignment_rhs(node) {
                // Visit RHS children FIRST so any side-effecting walk
                // steps (anon-sub Symbol creation in
                // `visit_anonymous_sub`, ref/scope allocation, plugin
                // hook firing) have run by the time we read the
                // rvalue's `InferredType`. Specifically:
                // `my $cb = sub {...}` needs `coderef_return_edge_for`
                // to see the (anon) Symbol already in
                // `anon_sub_symbols`, so the TC for `$cb`
                // carries `CodeRef { return_edge: HeldSub(_) }` —
                // uniform attachment shape with named subs, so
                // `ReturnExprReducer` claims arity-arm and Receiver-
                // substitution witnesses through the Symbol
                // attachment without a per-shape dispatch in the
                // chase site.
                self.queue_node_then(right, move |b| {
                    b.narrowing_as_of(walked, |b| b.narrow_fallback_rhs(node));
                    b.assignment_after_rhs(node, left, right);
                    if let Some(id) = declared_scalar {
                        if let Some(root) = b.stored_root(right) {
                            b.stored_aliases.insert(id, root);
                        }
                    }
                });
            } else if !left.is(Kind::VariableDeclaration) {
                // No RHS to read a type from, but the LHS still owes its refs.
                self.queue_node(left);
            }
        } else {
            // No left field — just visit children
            self.queue_children(node);
        }
    }

    /// How much of its value's type a declaration's right-hand side spells
    /// (`crate::model::file_analysis::Initializer`).
    fn initializer_of(&self, right: Node<'a>) -> crate::model::file_analysis::Initializer {
        use crate::model::file_analysis::Initializer;
        let right = crate::cst::peel_groups(right);
        if crate::cst::is_literal_value(right) {
            return Initializer::Literal;
        }
        match crate::cst::class_invocant(right, self.source) {
            Some(inv) => match self.token_class(inv).or_else(|| inv.utf8_text(self.source).ok().map(str::to_string)) {
                Some(class) => Initializer::NamedClassCall(class),
                None => Initializer::Opaque,
            },
            None => Initializer::Opaque,
        }
    }

    /// A compound write to a folded scalar: `.=` appends a foldable RHS to
    /// every value the variable folds to; anything else leaves a value the
    /// fold can't name, so the fold is dropped. The result is no longer one
    /// source literal, so the rename source goes with it.
    fn fold_compound_constant_string(&mut self, var: &str, node: Node<'a>) {
        let appended = (crate::cst::assign_op(node) == Some(crate::cst::AssignOp::Append))
            .then(|| {
                let right = node.field(Field::Right)?;
                KnownText::all(&Choices::every(|choices| {
                    choices.pick(var, || self.resolve_string_patterns(var, node)).then(&self.pattern_in(right, choices))
                }))
            })
            .flatten();
        self.write_constant(var, node, appended);
    }

    /// The fold a plain `VAR = RHS` binds: a scalar takes one string literal
    /// (keeping its span for rename) or a fully foldable interpolation, an
    /// array the RHS's string list, a hash its literal pairs. Anything else is `Values(None)`, a write
    /// the fold can't name.
    fn plain_write_fold(&self, var: &str, node: Node<'a>) -> ConstFold<'a> {
        let rhs = self.assignment_rhs(node);
        if var.starts_with('@') {
            if let Some(grep) = rhs.filter(|r| crate::cst::is_grep(crate::cst::peel_groups(*r))) {
                return ConstFold::Test(grep);
            }
            return ConstFold::Values(rhs.map(|r| self.known_names(r)));
        }
        if !var.starts_with('$') {
            return ConstFold::Values(None);
        }
        match rhs {
            Some(right) if right.is(Kind::StringLiteral) => match crate::cst::string_value(right, self.source) {
                Some((text, span)) => ConstFold::Literal(text, span),
                None => ConstFold::Values(None),
            },
            Some(right) if crate::cst::is_written_callable(right) => ConstFold::Callable(right),
            Some(right)
                if right.is(Kind::InterpolatedStringLiteral)
                    || crate::cst::is_concat(right)
                    || crate::cst::chosen_operands(right).is_some()
                    || self.path_maker(right).is_some() =>
            {
                let patterns = self.string_patterns(right);
                match KnownText::all(&patterns) {
                    Some(values) => ConstFold::Values(Some(values)),
                    None if patterns.iter().all(|p| p.spelled_len() == 0) => ConstFold::Values(None),
                    None => ConstFold::Partial(patterns),
                }
            }
            Some(right) if super::narrowing::is_test(right, self.source) => ConstFold::Test(right),
            _ => ConstFold::Values(None),
        }
    }

    /// The half of `visit_assignment` that can only run once the RHS subtree
    /// is walked: read the rvalue's type, seed constraints and key writes
    /// from it, then descend the LHS.
    ///
    /// Split out because the shape is descend → work → descend, which the
    /// `queue_children_then` combinator deliberately cannot express. The type
    /// read is only valid after the RHS walk has allocated its refs and
    /// anon-sub symbols.
    fn assignment_after_rhs(&mut self, node: Node<'a>, left: Node<'a>, right: Node<'a>) {
        if self.default_of_param_field(node, left, right) {
            return;
        }
        let op = crate::cst::assign_op(node);
        let at = crate::cst::assignment_write_point(self.syntax, node);
        // A literal assigned to a hash or a hashref variable writes its keys:
        // each is a key access on that variable, grouped with the `$h{k}` /
        // `$h->{k}` reads. The valid RHS is sigil-keyed: `%h = (LIST)` (a
        // `%h = {…}` is an uneven list) and `$h = {HASHREF}` (a `$h = (…)`
        // is its last element). A `bless {…}` or a call is no bare literal:
        // those keys are the class's or the callee's.
        if op == Some(crate::cst::AssignOp::Plain) {
            if let Some(name) = self.get_var_text_from_lhs(left) {
                let literal = match name.chars().next() {
                    Some('%') => matches!(right.kind_of(), Kind::ListExpression | Kind::ParenthesizedExpression),
                    Some('$') => right.is(Kind::AnonymousHashExpression),
                    _ => false,
                };
                if literal {
                    self.emit_lexical_hash_literal_keys(&name, right);
                }
            }
            // A literal stored under a key (`$h->{opts} = {…}`) holds that
            // key's level.
            if crate::cst::peel_groups(left).is(Kind::HashElementExpression) {
                let element = crate::cst::peel_groups(left).id();
                self.hold_literal(Some(&crate::cst::Element::Node(right)), super::HoldingKey::Element(element));
            }
        }
        // Every write RESETS its targets — a declaration and a plain
        // assignment alike: the marker lands now, before the walk types
        // anything downstream of it, so a later `my $o = $x` folds against
        // the value this write produced rather than the belief it replaced.
        // A first write retires nothing, so a declaration costs nothing; the
        // facts a declaration must not kill (a parameter assertion) are
        // anchored at the binding site, never before it.
        {
            let scope = self.current_scope();
            match self.lhs_list_targets(left) {
                Some(targets) => {
                    for (vt, _) in targets {
                        if !left.is(Kind::VariableDeclaration) {
                            self.place_rewritten(&vt, &[], !vt.starts_with('$'), node, at);
                        }
                        self.push_reset_marker(vt, scope, at);
                    }
                }
                None => {
                    if let Some(vt) = self.get_var_text_from_lhs(left) {
                        if !left.is(Kind::VariableDeclaration) {
                            self.place_rewritten(&vt, &[], !vt.starts_with('$'), node, at);
                        }
                        self.push_reset_marker(vt, scope, at);
                    }
                }
            }
        }
        // Push the RHS's Expr(span) witness so the bag is
        // canonical for this expression, then query for the
        // resolved type. `emit_expr_witness` covers every
        // shape via `expr_payload` — literals, anon-subs,
        // constructor patterns, binary ops, scalars, calls,
        // ternaries; Edge payloads resolve through the
        // registry's materialization.
        self.emit_expr_witness(right);
        // The assignment's own value, for `return $x ||= …` and friends.
        self.emit_expr_witness(node);
        let stored = self.stored_value(node, right);
        let mut value_span = node_to_span(stored);
        let mut inferred = None;
        // The array or hash assigned whole, named or behind a reference
        // (`%$r = …`).
        use crate::model::conventions::Sigil;
        let assigned = crate::cst::assigned_container(left);
        // `my %h = (k => v, …)` — the list IS a hash literal in
        // this position, the hashref's second spelling. The
        // list's own Expr witness can't carry that (its meaning
        // depends on the LHS sigil), so type it from the LHS
        // side through the same shape builder.
        if op == Some(crate::cst::AssignOp::Plain)
            && (crate::cst::is_list_literal(right) || right.is(Kind::StubExpression))
        {
            // `()` is a `stub_expression`: the empty list, so `my %h = ()`
            // is the empty closed shape.
            match assigned {
                Some(Sigil::Hash) => inferred = Some(self.hash_literal_payload(right, crate::model::file_analysis::ListForm::Values)),
                Some(Sigil::Array) => inferred = self.list_literal_payload(right),
                _ => {}
            }
        } else if op == Some(crate::cst::AssignOp::Plain) && self.lhs_list_targets(left).is_none() {
            // Any other value assigned to a hash is read as its pairs, and
            // one assigned to an array as its values: `my %h = @pairs`,
            // `my @l = %h`.
            use crate::model::witnesses::{Composite, HashPart, ProjectionStep, WitnessAttachment, WitnessPayload};
            let value = WitnessAttachment::Expr(node_to_span(right));
            match assigned {
                Some(Sigil::Hash) => {
                    inferred = Some(WitnessPayload::Composite(Box::new(Composite::Hash {
                        parts: vec![HashPart::Spread { of: value, past: 0 }],
                        form: crate::model::file_analysis::ListForm::Values,
                    })));
                }
                Some(Sigil::Array) => {
                    inferred = Some(WitnessPayload::Projected { base: value, step: ProjectionStep::Values { gives: self.entry_gives(right) } });
                }
                _ => {}
            }
        }
        // What an array or hash holds of the list it is given is that list
        // read as the target's sigil makes it, not the list itself: it is
        // the assignment's own value (an aggregate assignment's value is
        // none other), and the write stores that, so a join of the
        // variable's writes (`%by = (%by, %$b)` round a loop) joins hashes.
        if let Some(it) = inferred.filter(|_| self.lhs_list_targets(left).is_none()) {
            use crate::model::witnesses::{Witness, WitnessAttachment, WitnessSource};
            let span = node_to_span(node);
            self.push_witness(Witness {
                attachment: WitnessAttachment::Expr(span),
                source: WitnessSource::Builder("expression".into()),
                payload: it,
                span,
            });
            value_span = span;
        }
        // The target's value is the edge to what the write stored, minted
        // now so walk-time readers downstream see it.
        if self.lhs_list_targets(left).is_none() {
            if let (Some(token), Some(vt)) = (self.lhs_variable(left), self.get_var_text_from_lhs(left)) {
                self.push_flow_edge(
                    vt,
                    token,
                    left,
                    at,
                    value_span,
                    crate::model::file_analysis::Extraction::Whole,
                    !left.is(Kind::VariableDeclaration),
                );
            }
        }
        if self.lhs_list_targets(left).is_some() {
            // List/destructuring assignment is minted + typed by the
            // declarative `@flow` query pass (`mint_flow_edges_via_query`),
            // which reuses the same `lhs_list_targets`/`list_element_nodes`
            // pairing. This guard just keeps the eager arm below from
            // mis-typing a list's first var (`get_var_text_from_lhs`
            // returns only `$a`) as the whole RHS.
        }
        // The unresolved single-var case (a cross-file chain that
        // didn't type at walk time) is now minted + lowered by the
        // declarative `@flow` query pass (`mint_flow_edges_via_query`),
        // as a fallback that doesn't override the eager TC above.
        // `.=`/`+=`/…: the target holds the operator's result, so the RHS's
        // ternary says nothing about it.
        let carries_rhs = op.is_some_and(crate::cst::AssignOp::carries_rhs);
        // A ternary's arms are witnessed once their refs exist (a method
        // call arm is an edge to its ref); the target reads them through
        // its flow edge, as its sigil reads the value.
        if carries_rhs && right.is(Kind::ConditionalExpression) {
            self.emit_expr_witness(right);
        }
        // `local $h{k} = v` writes `$h{k}` as `$h{k} = v` does.
        let target = crate::cst::localized_target(left);
        // `$obj->{k} = <rhs>` slot-type seed. Record key-span →
        // rhs-span so `populate_witness_bag` can mint
        // `Member{owner_class, k, Holds} → Edge(Expr(rhs_span))`
        // keyed off the matching HashKeyAccess Write ref (whose
        // span is this key node's span). `emit_expr_witness(right)`
        // already published the RHS's `Expr(rhs_span)`; a compound write
        // stores the assignment's own value instead.
        if target.is(Kind::HashElementExpression) {
            if let Some(key_node) = target.field(Field::Key) {
                // The object written through, as the edge a positionless
                // read of it takes: a variable's value where its binding's
                // scope ends (a hash written and then blessed is the object
                // it becomes), anything else the value of the expression.
                let receiver = crate::cst::element_deref_base(target).map(|base| self.object_edge(base));
                let site = super::SlotWriteSite { rhs: node_to_span(stored), receiver };
                self.note_key_value(node_to_span(key_node), site.rhs);
                self.slot_write_rhs_span.insert(node_to_span(key_node), site);
            }
        }
        if matches!(
            target.kind_of(),
            Kind::HashElementExpression | Kind::ArrayElementExpression
        ) {
            use crate::model::witnesses::{WitnessAttachment, WrittenValue};
            self.record_key_write(target, Some(WrittenValue::Of(WitnessAttachment::Expr(node_to_span(stored)))), true, self.current_scope());
        }
        if crate::cst::whole_referent(target).is_some() {
            // `x=` repeats what is there: how often, nothing says.
            let stored = match op == Some(crate::cst::AssignOp::Plain) {
                false => Assigned::Unseen,
                true if right.is(Kind::StubExpression) || crate::cst::list_elements_or_self(right).is_empty() => Assigned::Nothing,
                true => Assigned::Values(node),
            };
            self.record_referent_write(node, target, stored, self.current_scope());
        }
        // Slice / keyval writes (`@h{qw(a b)} = …`, `%h{k} = …`,
        // `@$h{…}`) land several keys at once: a write of any key of
        // a hash, so a closed shape can't claim the slice-written keys
        // as misses, and an undef container vivifies to a hash.
        // An array slice (`@a[0, 1] = …`) rewrites positions, a length
        // write (`$#a = 0`) how many there are.
        let edited = match target.kind_of() {
            Kind::SliceExpression | Kind::KeyvalExpression if target.field(Field::Hash).or_else(|| target.field(Field::Hashref)).is_some() => Some(WriteKey::AnyKey),
            Kind::SliceExpression | Kind::KeyvalExpression => Some(WriteKey::AnyIndex),
            Kind::Arraylen | Kind::ArraylenDerefExpression => Some(WriteKey::Unknown),
            _ => None,
        };
        if let Some(key) = edited {
            self.record_container_edits(node, target, self.current_scope(), vec![(key, None)]);
        }
        self.hand_on_assignment(node);
        // Visit LHS children (except the variable_declaration we already handled)
        if !left.is(Kind::VariableDeclaration) {
            self.queue_node(left);
        }
    }

    /// The sub of this file a call of `name` (as written) at `at` runs: the
    /// one its qualifier's package declares, or, for a bare name, the package
    /// in force. A same-named sub of another package is not it, whoever
    /// declared it: a helper a plugin declares on the controller class is no
    /// more in reach of `schema()` than a written `sub schema` elsewhere.
    pub(super) fn find_callee_symbol(&self, name: &str, at: Point) -> Option<SymbolId> {
        self.declared_callables(name, at).next().map(|s| s.id)
    }

    /// What a call of `name` (as written) at `call` runs, once the file's
    /// declarations are settled.
    pub(super) fn called_sub_at(&self, name: &str, call: Node<'a>) -> super::HeldBy {
        let (qualifier, bare) = crate::model::file_analysis::split_qualified(name, &crate::model::conventions::PERL_SPELLINGS);
        let at = self.import_scope_at(call.start_position());
        self.held_by(bare, qualifier.map_or_else(|| at.package(), qualifier_package), call)
    }

    /// Whether a call whose callee is written `written` runs Perl's own
    /// function rather than a sub: a name Perl owns, unless a `use` put a sub
    /// in its place. One that gives way to the package's own sub counts here,
    /// and is asked with [`Self::runs_over_own_sub`]. `&push` and `Foo::push`
    /// are not names Perl owns.
    pub(super) fn runs_builtin(&self, written: &str, call: Node<'a>) -> bool {
        crate::model::builtins::is_builtin(written)
            && self.import_bound_callee(call, written).is_none_or(|(module, _)| crate::model::conventions::turns_on_features(&module))
    }

    /// `runs_builtin`, where the package may declare a sub of the name too.
    // TODO(enabled-features): `say` runs Perl's own under any `use` that turns
    // the feature on; only `use feature 'say'` is read. Rule: a scope states
    // the features in force, as it states strict's (`Scope::declaration_rules`),
    // from `use VERSION` and a plugin's word for a module that turns them on.
    pub(super) fn runs_over_own_sub(&self, written: &str, call: Node<'a>) -> bool {
        self.runs_builtin(written, call)
            && (crate::model::builtins::runs_over_a_sub(written) || self.import_bound_callee(call, written).is_some())
    }

    /// Whether that call runs Perl's own function: nothing took its place, not
    /// a `use` and not a sub of the package Perl has seen by then.
    pub(super) fn runs_perls_own(&self, written: &str, call: Node<'a>) -> bool {
        self.runs_builtin(written, call)
            && (self.runs_over_own_sub(written, call) || !self.sub_declared_before(written, call.start_position()))
    }

    /// The sub a named unary runs where its word gives way to one Perl has
    /// seen by then (`sub lock {…}` above `lock($f)`).
    pub(super) fn sub_in_place_of_unary(&self, node: Node<'a>) -> Option<&'a str> {
        let word = node.is(Kind::Func1opCallExpression).then(|| crate::cst::callee_word(node, self.source)).flatten()?;
        (crate::model::builtins::is_builtin(word) && !self.runs_perls_own(word, node)).then_some(word)
    }

    /// The subs of this file `name`, as written at `at`, may be.
    fn declared_callables(&self, name: &str, at: Point) -> crate::model::file_analysis::FoundSymbols<'_> {
        let (qualifier, bare) = crate::model::file_analysis::split_qualified(name, &crate::model::conventions::PERL_SPELLINGS);
        let package = qualifier.map_or_else(|| self.import_scope_at(at).package(), qualifier_package);
        self.symbols.qualified_callables(bare, package)
    }

    /// Whether Perl has seen a sub named `name` (as written) by `at`. A parse
    /// decision Perl makes while compiling reads this view: a sub declared
    /// further down does not count yet.
    ///
    /// An unqualified name is looked up in the package in force at `at`, as
    /// Perl does: `sub Foo` in another package of the file does not count,
    /// and a sub imported by name into this package does.
    pub(super) fn sub_declared_before(&self, name: &str, at: Point) -> bool {
        let imported = || {
            let (qualifier, bare) = crate::model::file_analysis::split_qualified(name, &crate::model::conventions::PERL_SPELLINGS);
            qualifier.is_none() && self.imports.binding(self.import_scope_at(at).parsed_before(at), bare).is_some()
        };
        self.declared_callables(name, at).any(|s| s.span.start < at) || imported()
    }

    /// Locate the SymbolId for a Sub/Method named `name` whose body's
    /// inner scope is (an ancestor of) `body_scope`.
    pub(super) fn find_sub_symbol_for(&self, name: &str, body_scope: ScopeId) -> Option<SymbolId> {
        let mut cursor = Some(body_scope);
        while let Some(sid) = cursor {
            let s = &self.scopes[sid.0 as usize];
            if let ScopeKind::Sub { name: n } | ScopeKind::Method { name: n } = &s.kind {
                if n == name {
                    return s.owner;
                }
            }
            cursor = s.parent;
        }
        None
    }

    /// The Sub/Method symbol of the innermost sub scope at or around
    /// `inner_scope`.
    pub(super) fn find_sub_symbol_for_scope(&self, inner_scope: ScopeId) -> Option<SymbolId> {
        let mut cursor = Some(inner_scope);
        while let Some(sid) = cursor {
            let s = &self.scopes[sid.0 as usize];
            if matches!(s.kind, ScopeKind::Sub { .. } | ScopeKind::Method { .. }) {
                return s.owner;
            }
            cursor = s.parent;
        }
        None
    }
}

/// The package a written qualifier names: `::f` is `main`'s.
pub(super) fn qualifier_package(qualifier: &str) -> &str {
    if qualifier.is_empty() { "main" } else { qualifier }
}

/// Whether a call written with `qualifier` may bind to a sub this file
/// declares in `sym_package`.
///
/// The qualifier is not decoration: `Data::Dumper::stat()` and `stat()` name
/// different subs, and `CORE::stat()` names the builtin *precisely because*
/// something else called `stat` is in scope. Dropping it made every qualified
/// call bind to any same-named local sub, which inverts the one thing the
/// author wrote the qualifier to say.
///
/// An unqualified call keeps the plain name match. A qualified one has to name
/// the declaring package — with `main` (and its bare `::foo` shorthand)
/// covering subs in a file that declares no package at all. Nothing here knows
/// about `CORE`: it names no package this file declares, so it falls out.
pub(super) fn qualifier_admits_local_sub(qualifier: Option<&str>, sym_package: Option<&str>) -> bool {
    let Some(qualifier) = qualifier else {
        return true;
    };
    let qualifier = qualifier_package(qualifier);
    match sym_package {
        Some(pkg) => pkg == qualifier,
        None => qualifier == "main",
    }
}

/// A plain write's effect on the constant table, computed before the
/// declaration it may introduce is visited.
enum ConstFold<'a> {
    Literal(KnownText, Span),
    Values(Option<Vec<KnownText>>),
    Partial(Vec<StringPattern>),
    Callable(Node<'a>),
    /// An expression the variable has the truth of (`narrowing::is_test`).
    Test(Node<'a>),
}

/// The kinds a sub or method declaration carries.
const SUB_DECLARATION_KINDS: &[Kind] = &[Kind::SubroutineDeclarationStatement, Kind::MethodDeclarationStatement];

/// How a statement rewrites an `@ISA` (`Builder::record_isa_write`).
#[derive(Clone, Copy)]
pub(super) enum IsaEdit {
    Assign,
    Append,
    Prepend,
    /// `splice @ISA, OFFSET, LENGTH, LIST`; `None` is an operand that is
    /// present but not a literal integer.
    Splice { offset: Option<Option<i64>>, length: Option<Option<i64>> },
}

/// The elements `splice` removes from a list of `len`, by Perl's rules for
/// negative and out-of-range operands. An absent offset is 0 and an absent
/// length runs to the end; `None` when an operand is not a literal.
fn splice_range(len: usize, offset: Option<Option<i64>>, length: Option<Option<i64>>) -> Option<std::ops::Range<usize>> {
    let n = len as i64;
    let off = match offset {
        None => 0,
        Some(o) => {
            let o = o?;
            if o < 0 { (n + o).max(0) } else { o.min(n) }
        }
    };
    let take = match length {
        None => n - off,
        Some(l) => {
            let l = l?;
            if l < 0 { (n - off + l).max(0) } else { l.min(n - off) }
        }
    };
    Some(off as usize..(off + take) as usize)
}
