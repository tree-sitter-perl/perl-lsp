//! Completion + signature help: priority constants, candidate types, the
//! completion query methods and their helpers.

use super::*;
use crate::model::conventions::{CarrierKind, CarrierSpelling};

// ---- Completion priority constants ----
//
// Lower numbers sort first. Used by both file_analysis (local completions)
// and symbols.rs (cross-file completions).

/// Variables, local subs, methods — direct scope match.
pub const PRIORITY_LOCAL: u8 = 0;
/// General subs, hash keys, keyval args — file-wide match.
pub const PRIORITY_FILE_WIDE: u8 = 10;
/// Explicitly imported via `use Foo qw(bar)`.
pub const PRIORITY_EXPLICIT_IMPORT: u8 = 12;
/// Bare `use Foo;` @EXPORT symbol (no qw list to edit).
pub const PRIORITY_BARE_IMPORT: u8 = 15;
/// Sub already used as first param (less relevant).
pub const PRIORITY_LESS_RELEVANT: u8 = 20;
/// Perl builtin functions (the BUILTIN resolution tier's source) — always
/// valid, but user code outranks the language's own vocabulary.
pub const PRIORITY_BUILTIN: u8 = 30;
/// A name the file has not imported, joined to an existing `qw()` list.
/// Picking it edits the imports, so it ranks below every name already in
/// reach, builtins included.
pub const PRIORITY_AUTO_ADD_QW: u8 = 33;
/// A name from a module the file does not use — inserts a `use` statement.
pub const PRIORITY_UNIMPORTED: u8 = 36;
/// Dynamic hash keys (may not exist).
pub const PRIORITY_DYNAMIC: u8 = 50;
/// Pack closure-universe names (headers' file-scope symbols) — sort after
/// every in-scope identifier (the adapter renders this tier past `z`).
pub const PRIORITY_CLOSURE: u8 = 90;

// ---- Method resolution types ----

/// One unmet role contract: `package` composes (transitively) `role`,
/// which `requires 'name'`, and nothing in `package`'s MRO provides
/// it. `via_parent` is the direct parent edge the role was reached
/// through — the `with 'X'` ref the diagnostic anchors to.
#[derive(Debug, Clone)]
pub struct UnfulfilledRequire {
    pub package: String,
    pub role: String,
    pub name: String,
    pub via_parent: String,
}

/// Result of resolving a method through the inheritance chain.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum MethodResolution {
    /// Found in a local class within this file.
    Local { class: String, sym_id: SymbolId },
    /// Found in a cross-file module. `def_module` names the module the
    /// definition actually lives in: `Some(m)` when the hit came through a
    /// plugin BRIDGE (the synthesized symbol lives in bridging module `m`, not
    /// in `class`'s own module); `None` for a real method in `class`'s module.
    /// Every consumer resolves location/signature the same way —
    /// `whole_present(get_cached(def_module.unwrap_or(class))).sub_info_view(method)` — so bridged
    /// helpers and real inherited methods share one code path.
    ///
    /// `widened` records that the walk found the member on a same-leaf
    /// class the origin never named — the honest over-approximation a
    /// leaf-keyed candidate table admits when the pinned identity declares
    /// nothing. The answer still lands (dirty real-world editing wants it),
    /// but it is confidently wrong whenever the code is, so the diagnostics
    /// lane reads this flag and says so (`docs/adr/class-identity.md`).
    ///
    /// `member` is the member's name as the declaration found spells it, so
    /// a by-role ask (`MemberKey::Constructor`) carries its answer out of
    /// the walk that found it, and `flags` are the declaration's own (empty
    /// where the hit is a name-keyed lane with no declaration in hand).
    CrossFile { class: String, member: String, def_module: Option<String>, widened: bool, flags: SymbolFlags },
}

impl MethodResolution {
    /// The class the method resolved on (both variants carry it).
    pub fn class(&self) -> &str {
        match self {
            MethodResolution::Local { class, .. } | MethodResolution::CrossFile { class, .. } => class,
        }
    }
}

/// Result of resolving a sub/method call — local symbol or cross-file metadata.
pub enum ResolvedSub<'a> {
    /// Found locally in this file's symbols.
    Local(&'a Symbol),
    /// Found in a cross-file module via ModuleIndex.
    CrossFile {
        params: Vec<ParamInfo>,
        /// Inferred type per param (parallel to `params`); `None` if unknown.
        param_types: Vec<Option<InferredType>>,
        is_method: bool,
        /// The names the callable takes as named arguments.
        input_keys: Vec<String>,
    },
}

// ---- Completion types ----

/// The model-level import fact on a completion candidate: this name is
/// importable from a module. The candidate carries the FACT; the LSP
/// adapter composes it with the slot's import affordance (where an edit
/// may land) into the actual text edit — edit shaping never happens in
/// the model.
#[derive(Debug, Clone)]
pub enum ImportFact {
    /// The name can join an existing `use module qw(...)` list whose
    /// closing paren sits at `qw_close` (an import-statement fact of the
    /// origin file).
    AddToQw { name: String, qw_close: Point },
    /// No importing `use` exists yet — accepting the candidate needs a new
    /// `use module qw(name);` statement (placement is the adapter's).
    NewUse { module: String, name: String },
}

/// Where a receiver's member stands among the others, compared after its
/// priority tier and before its label: on a class receiver, the class's
/// own methods first; then what the project declares before what a
/// dependency does, then a public name before one the runtime calls before
/// an internal one, then the nearer class before the farther.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberRank {
    /// Called on the class, not an instance (`SymbolFlags::STATIC`, or a
    /// constructor).
    pub class_level: bool,
    /// The receiver is a class and this member is the class's: set by the
    /// asker that knows the receiver (`MemberRank::on_class_receiver`).
    pub fits_receiver: bool,
    pub declared: FileRole,
    pub role: NameRole,
    /// Inheritance edges from the receiver's class to the declaring one.
    pub depth: u16,
}

/// What a member's name says about who calls it (`SymbolFlags::INTERNAL`,
/// `SymbolFlags::HOOK`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NameRole {
    Public,
    Hook,
    Internal,
}

impl NameRole {
    pub fn of(flags: SymbolFlags) -> Self {
        if flags.contains(SymbolFlags::INTERNAL) {
            NameRole::Internal
        } else if flags.contains(SymbolFlags::HOOK) {
            NameRole::Hook
        } else {
            NameRole::Public
        }
    }
}

/// Where a class's members are found during a receiver's walk: the file
/// role of the analysis declaring them and the class's depth. A member's
/// rank is this plus what its name says.
#[derive(Debug, Clone, Copy)]
pub struct MemberPlace {
    pub declared: FileRole,
    pub depth: usize,
}

impl MemberPlace {
    /// The members another file declares, at `depth`. A file with no record
    /// is not known to be a dependency, so its members are never the ones a
    /// list holds back.
    pub fn in_file(
        module_index: Option<&dyn CrossFileLookup>,
        path: &crate::util::canonical_path::CanonicalPath,
        depth: usize,
    ) -> Self {
        MemberPlace { declared: module_index.and_then(|i| i.file_role(path)).unwrap_or(FileRole::Workspace), depth }
    }

    pub fn rank(self, flags: SymbolFlags) -> Option<MemberRank> {
        Some(MemberRank {
            class_level: flags.intersects(SymbolFlags::STATIC | SymbolFlags::CONSTRUCTOR),
            fits_receiver: false,
            declared: self.declared,
            role: NameRole::of(flags),
            depth: u16::try_from(self.depth).unwrap_or(u16::MAX),
        })
    }
}

impl MemberRank {
    /// A member left out of the list until the typed prefix names it: an
    /// internal name a dependency declares is the dependency's business.
    pub fn waits_for_prefix(&self) -> bool {
        self.declared == FileRole::Dependency && self.role == NameRole::Internal
    }

    /// Ranked for a receiver that is a class: its class-level members
    /// come first.
    pub fn on_class_receiver(&mut self) {
        self.fits_receiver = self.class_level;
    }

    /// The rank as sort text, in the order it compares.
    pub fn sort_key(&self) -> String {
        let declared = match self.declared {
            FileRole::Workspace => 0,
            FileRole::Dependency => 1,
        };
        let fits = u8::from(!self.fits_receiver);
        format!("{fits}{declared}{}{:03}", self.role as u8, self.depth.min(999))
    }
}

/// A completion candidate from FileAnalysis resolution (pure table lookup).
#[derive(Debug, Clone)]
pub struct CompletionCandidate {
    pub label: String,
    pub kind: SymKind,
    /// The member is declared `static` (the extraction's "static"
    /// attribute): what a scoped access (`Foo::`) offers.
    pub is_static: bool,
    pub detail: Option<String>,
    pub insert_text: Option<String>,
    pub sort_priority: u8,
    /// Additional text edits applied when this candidate is accepted.
    /// Composed by the ADAPTER (from `import_fact` + the slot's
    /// affordance, or a slot-local fix like the `.`→`->` operator swap) —
    /// model-side gathering leaves this empty.
    pub additional_edits: Vec<(Span, String)>,
    /// See `ImportFact` — the importable-from fact, when this candidate is
    /// import-sourced.
    pub import_fact: Option<ImportFact>,
    /// Plugin-provided display override. When `Some`, the LSP adapter renders
    /// the candidate with this kind instead of `kind`'s default mapping. Lets
    /// helpers/routes/DSL verbs carry their plugin-chosen icon all the way
    /// through completion without leaking plugin specifics into the core.
    pub display_override: Option<HandlerDisplay>,
    /// Where a receiver's member stands among the others (`None` for
    /// everything that is not a receiver's member).
    pub member_rank: Option<MemberRank>,
}

/// Signature info for a sub/method, resolved from the symbol table.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct SignatureInfo {
    pub name: String,
    pub params: Vec<ParamInfo>,
    pub is_method: bool,
    /// End of the sub body — used to query inferred types for params.
    pub body_end: Point,
    /// Pre-resolved param types (for cross-file subs where body_end is meaningless).
    pub param_types: Option<Vec<Option<InferredType>>>,
}

// ---- Completion query methods ----

impl FileAnalysis {
    /// Complete variables at a point with cross-sigil forms.
    pub fn complete_variables(&self, point: Point, sigil: char) -> Vec<CompletionCandidate> {
        let visible = self.visible_symbols(point);
        let mut seen = HashSet::<(String, char)>::new();
        let mut candidates = Vec::new();

        // Innermost declaration first (deepest scope), stable for ties.
        let mut vars: Vec<(&Symbol, std::cmp::Reverse<usize>)> = visible
            .into_iter()
            .filter(|s| matches!(s.kind, SymKind::Variable | SymKind::Field))
            // The token being typed is never its own completion — an
            // undeclared one is already an implicit global anchored there.
            .filter(|s| !(s.selection_span.start <= point && point <= s.selection_span.end))
            .filter(|s| matches!(s.detail, SymbolDetail::Variable { .. } | SymbolDetail::Field { .. }))
            .map(|s| (s, std::cmp::Reverse(scope_depth(&self.scopes, s.scope))))
            .collect();
        vars.sort_by_key(|(_, depth)| *depth);

        for (sym, _depth) in vars {
            let (bare_name, decl_sigil) = match &sym.detail {
                SymbolDetail::Variable { sigil: ds, .. } => {
                    (sym.name[1..].to_string(), *ds)
                }
                SymbolDetail::Field { sigil: ds, .. } => {
                    (sym.name[1..].to_string(), *ds)
                }
                _ => continue,
            };
            let key = (bare_name.clone(), decl_sigil);
            if seen.contains(&key) {
                continue;
            }
            seen.insert(key);

            // Tier, not magnitude: an in-scope lexical must outrank every
            // cross-file tier (imports at 12/15, auto-import at 18/25,
            // builtins at 30) or the rank-then-cut cap deletes the asker's
            // own variables in favor of the workspace firehose. The old
            // `min(scope_size, 255)` spelling saturated to 255 for any
            // multi-line scope (its size counted rows*10000), which parked
            // every real lexical BELOW all of those tiers — invisible while
            // completion was uncapped, candidate loss the day it wasn't.
            // Innermost-shadow selection still rides the scope-depth sort
            // above; within a tier the client tie-breaks by label.
            let priority = match &self.scopes[sym.scope.0 as usize].kind {
                ScopeKind::File => PRIORITY_FILE_WIDE,
                _ => PRIORITY_LOCAL,
            };
            let detail = match &sym.detail {
                SymbolDetail::Variable { decl_kind, .. } => Some(decl_kind.label().to_string()),
                SymbolDetail::Field { .. } => Some("field".to_string()),
                _ => None,
            };

            generate_cross_sigil_candidates(
                &bare_name,
                decl_sigil,
                sigil,
                detail,
                priority,
                &mut candidates,
            );
        }

        candidates
    }

    /// The variables this language's runtime defines (`$_`, `@ARGV`,
    /// `%ENV`), in the forms a bare `sigil` takes them, as a built-in tier
    /// below every declared variable. A form `declared` already offers —
    /// the file's own `our @ISA` — is left to it.
    pub fn complete_runtime_variables(&self, sigil: char, declared: &[CompletionCandidate]) -> Vec<CompletionCandidate> {
        let mut candidates = Vec::new();
        for (name, _) in crate::model::conventions::conventions_of(&self.language).runtime_variables() {
            let mut chars = name.chars();
            let Some(decl_sigil) = chars.next() else { continue };
            generate_cross_sigil_candidates(
                chars.as_str(),
                decl_sigil,
                sigil,
                Some("built-in".to_string()),
                PRIORITY_BUILTIN,
                &mut candidates,
            );
        }
        candidates.retain(|c| !declared.iter().any(|d| d.label == c.label));
        candidates
    }

    /// Complete methods for an invocant (variable or class name) at a point.
    pub fn complete_methods(
        &self,
        invocant: &str,
        point: Point,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<CompletionCandidate> {
        let classes = self.invocant_classes_in_scope(
            invocant,
            self.scope_at(point).unwrap_or(ScopeId(0)),
            point,
            module_index,
        );

        // Pass `module_index` so the ancestor walk reaches CROSS-FILE
        // parents. Without it, an untyped `$self` (e.g. assigned via
        // `$class->SUPER::new`, which the bag can't yet type) resolves to
        // the enclosing class but offers only its OWN methods — inherited
        // methods from a `use parent`/`-base` ancestor vanish.
        let candidates = self.shared_members(&classes, |cn| self.complete_methods_for_class(cn, module_index));
        if !candidates.is_empty() {
            return candidates;
        }

        // Fallback: native subs/methods in file, deduped by label.
        //
        // Plugin-synthesized entries are skipped on purpose. A plugin
        // emits Methods on specific classes (Mojo helpers on
        // Controller, DBIC accessors on the schema, etc.); without a
        // known receiver type we can't say which ones apply here.
        // Surfacing them blindly dumps framework noise onto every
        // untyped `$x->` call site. Native entries stay — those are
        // always valid candidates regardless of receiver.
        let mut seen = HashSet::<String>::new();
        self.symbols
            .iter()
            .filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method))
            // An anonymous sub (name `(anon)`) has no callable name — never a
            // method candidate. Gate on callability, not the `(anon)` spelling.
            .filter(|s| crate::model::conventions::is_callable_sub_name(&s.name, self.names()))
            // Lexicals never complete bare on a receiver; the `&name` lane
            // (`complete_lexical_methods_at`) is their one member source.
            .filter(|s| !matches!(&s.detail, SymbolDetail::Sub { lexical: true, .. }))
            .filter(|s| !s.namespace.is_framework())
            .filter(|s| seen.insert(s.name.clone()))
            .map(|s| CompletionCandidate {
                label: s.name.clone(),
                kind: s.kind,
                is_static: false,
                detail: Some(
                    if matches!(s.kind, SymKind::Method) {
                        "method"
                    } else {
                        "sub"
                    }
                    .to_string(),
                ),
                insert_text: None,
                sort_priority: PRIORITY_FILE_WIDE,
                additional_edits: vec![],
                import_fact: None,
                display_override: s.presentation.display,
                member_rank: None,
            })
            .collect()
    }

    /// Complete hash keys for a resolved owner.
    pub fn complete_hash_keys_for_owner(
        &self,
        owner: &HashKeyOwner,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<CompletionCandidate> {
        let defs = self.hash_key_defs_for_owner(owner);
        let detail_of = |key: &str| match owner {
            HashKeyOwner::Class(name) => format!("{}->{{{}}}", name, key),
            // A column is reached via its accessor / condition args, not a
            // hash deref — show the accessor form.
            HashKeyOwner::Bridged { class } => format!("{}->{}", class, key),
            HashKeyOwner::Variable { name, .. } => format!("{}{{{}}}", name, key),
            HashKeyOwner::Sub { name, .. } => format!("{}()->{{{}}}", name, key),
            HashKeyOwner::Input { name, .. } => format!("{}({} => …)", name, key),
            HashKeyOwner::AnonInput { callable, .. } => format!("{}({} => …)", self.symbol(*callable).name, key),
            HashKeyOwner::Handler { name, .. } => format!("{}({} => …)", name, key),
            HashKeyOwner::Held { .. } => format!("{}{{{}}}", owner.display_name(), key),
        };
        let mut seen = HashSet::new();
        let mut candidates = Vec::new();

        for def in defs {
            if !seen.insert(def.name.clone()) {
                continue;
            }

            let is_dynamic = matches!(
                &def.detail,
                SymbolDetail::HashKeyDef { is_dynamic: true, .. }
            );

            let detail = detail_of(&def.name);

            candidates.push(CompletionCandidate {
                label: def.name.clone(),
                kind: SymKind::Variable,
                is_static: false,
                detail: Some(detail),
                insert_text: None,
                sort_priority: if is_dynamic { PRIORITY_DYNAMIC } else { PRIORITY_FILE_WIDE },
                additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
            });
        }

        // A written key is a known key even with no def: a keyed access is an
        // open container, so a literal's keys and later writes join the set.
        let written = self.refs.iter().filter(|r| {
            r.access.is_write()
                && matches!(r.kind, RefKind::HashKeyAccess { .. })
                && self.key_owner(r, module_index).any(|o| o.found_by(owner))
        });
        for r in written {
            if !seen.insert(r.target_name.clone()) {
                continue;
            }
            candidates.push(CompletionCandidate {
                label: r.target_name.clone(),
                kind: SymKind::Variable,
                is_static: false,
                detail: Some(detail_of(&r.target_name)),
                insert_text: None,
                sort_priority: PRIORITY_FILE_WIDE,
                additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
            });
        }

        // A sub declared in another file: the keys live on its real
        // HashKeyDefs there, never on a local stub.
        if let (HashKeyOwner::Sub { package: Some(package), name }, Some(idx)) = (owner, module_index) {
            let there = idx.defining_module_cached(package, name).or_else(|| idx.candidate_defining_sub(package, name));
            if let Some(module) = there {
                let fa = idx.whole_present(&module);
                for key in fa.hash_key_defs_for_owner(owner).into_iter().map(|d| d.name.clone()) {
                    if seen.insert(key.clone()) {
                        candidates.push(CompletionCandidate {
                            label: key.clone(),
                            kind: SymKind::Variable,
                            is_static: false,
                            detail: Some(format!("{}()->{{{}}}", name, key)),
                            insert_text: None,
                            sort_priority: PRIORITY_FILE_WIDE,
                            additional_edits: vec![],
                            import_fact: None,
                            display_override: None,
                            member_rank: None,
                        });
                    }
                }
            }
        }

        candidates
    }

    /// Complete hash keys for a variable at a point.
    pub fn complete_hash_keys(
        &self,
        var_text: &str,
        point: Point,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<CompletionCandidate> {
        let mut owners = self.variable_keys_owner_at(var_text, point, module_index);
        if owners.is_empty() {
            if let Some(group) = self.key_group_spelled(var_text) {
                owners = KeyOwners::of(group);
            }
        }
        self.complete_hash_keys_for_owners(&owners, module_index)
    }

    /// The keys of every owner, in order, each label once.
    pub fn complete_hash_keys_for_owners(
        &self,
        owners: &KeyOwners,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<CompletionCandidate> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for owner in owners.iter() {
            out.extend(self.complete_hash_keys_for_owner(owner, module_index).into_iter().filter(|c| seen.insert(c.label.clone())));
        }
        out
    }

    /// Complete hash keys for a known class name (from expression type resolution).
    pub fn complete_hash_keys_for_class(
        &self,
        class_name: &str,
        _point: Point,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<CompletionCandidate> {
        self.complete_hash_keys_for_owner(&HashKeyOwner::Class(class_name.to_string()), module_index)
    }

    /// Complete hash keys for a sub's return value (from expression type resolution).
    ///
    /// Tries the caller's enclosing package first (local subs), then an
    /// unpackaged owner, then the cross-file producer (imported subs' return
    /// keys live on the producer's real HashKeyDef, reached via the index).
    pub fn complete_hash_keys_for_sub(
        &self,
        sub_name: &str,
        _point: Point,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<CompletionCandidate> {
        // Try each candidate owner variant until one has defs.
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let push_unique = |cands: Vec<CompletionCandidate>, out: &mut Vec<CompletionCandidate>, seen: &mut HashSet<String>| {
            for c in cands {
                if seen.insert(c.label.clone()) {
                    out.push(c);
                }
            }
        };
        for sym in &self.symbols {
            if (sym.kind == SymKind::Sub || sym.kind == SymKind::Method) && sym.name == sub_name {
                let owners = self.sub_returned_keys_owner(sym.id, module_index);
                push_unique(self.complete_hash_keys_for_owners(&owners, module_index), &mut out, &mut seen);
            }
        }
        let imported_owner = HashKeyOwner::Sub { package: None, name: sub_name.to_string() };
        push_unique(self.complete_hash_keys_for_owner(&imported_owner, module_index), &mut out, &mut seen);

        // Body-derived keys: if the sub has a final hashref-ish param
        // (`sub foo { my ($x, $opts) = @_; $opts->{priority} }`), the
        // key accesses in the body reveal the expected option names.
        // Mirror of `complete_keyval_args` but for the nested-hash-literal
        // call shape (`foo($x, { | })`) routed through HashKey context.
        for sym in &self.symbols {
            if sym.name != sub_name { continue; }
            if !matches!(sym.kind, SymKind::Sub | SymKind::Method) { continue; }
            if !matches!(sym.detail, SymbolDetail::Sub { .. }) {
                continue;
            }
            let params = self.params_of(sym);
            let hashish = params
                .iter()
                .find(|p| p.pass == ParamPass::RestNamed)
                .or_else(|| params
                    .last()
                    .filter(|p| !p.is_invocant() && p.name.starts_with('$')));
            let bare_name = match hashish {
                Some(p) if p.name.len() > 1 => &p.name[1..],
                _ => continue,
            };
            let Some(body_scope) = self.find_body_scope(sym) else { continue };
            for k in self.hash_keys_in_scope(bare_name, body_scope) {
                if seen.insert(k.clone()) {
                    out.push(CompletionCandidate {
                        label: k,
                        kind: SymKind::Variable,
                        is_static: false,
                        detail: Some(format!("{}() option", sub_name)),
                        insert_text: None,
                        sort_priority: PRIORITY_FILE_WIDE,
                        additional_edits: vec![],
                        import_fact: None,
                        display_override: None,
                        member_rank: None,
                    });
                }
            }
        }

        out
    }

    /// Lexical methods (`my method name`) callable at `point`, offered with
    /// the `&` call-syntax prefix — `$invocant->&name(...)` is the only
    /// spelling that dispatches one, so the inserted text must carry it.
    /// Scope rule matches the bare lexical-sub gate: visible from the
    /// declaration down, within the declaring block only. The class-keyed
    /// MRO walk excludes these symbols entirely (they don't dispatch by
    /// name and are invisible cross-file); this lane is their one source.
    pub fn complete_lexical_methods_at(&self, point: Point) -> Vec<CompletionCandidate> {
        let mut out = Vec::new();
        for sym in &self.symbols {
            if !matches!(sym.kind, SymKind::Method) {
                continue;
            }
            if !matches!(&sym.detail, SymbolDetail::Sub { lexical: true, .. }) {
                continue;
            }
            if !crate::model::conventions::is_callable_sub_name(&sym.name, self.names()) {
                continue;
            }
            let enclosing = &self.scope(sym.scope).span;
            let visible = (point.row, point.column)
                >= (sym.span.start.row, sym.span.start.column)
                && (point.row, point.column) <= (enclosing.end.row, enclosing.end.column);
            if !visible {
                continue;
            }
            out.push(CompletionCandidate {
                label: format!("&{}", sym.name),
                kind: SymKind::Method,
                is_static: false,
                detail: Some("my method".to_string()),
                insert_text: Some(format!("&{}", sym.name)),
                sort_priority: PRIORITY_LOCAL,
                additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
            });
        }
        out
    }

    /// General completion: all variables (all sigils) + subs + packages.
    pub fn complete_general(&self, point: Point) -> Vec<CompletionCandidate> {
        let mut candidates = Vec::new();

        // Variables (all sigils). The sigil-lane contract is "the client's
        // buffer already holds the typed sigil", so every variable
        // insert_text omits it (the client word-replaces the part after the
        // sigil). This is the BARE-cursor lane — no sigil exists in the
        // buffer, so inserting that text verbatim writes sigil-less code
        // (`emit('connect', self)`). Restore the requested sigil onto the
        // insert; the label already carries it.
        for sigil in ['$', '@', '%'] {
            candidates.extend(self.complete_variables(point, sigil).into_iter().map(|mut c| {
                c.insert_text = Some(match c.insert_text.take() {
                    Some(t) => format!("{sigil}{t}"),
                    None => c.label.clone(),
                });
                c
            }));
        }

        // Subs
        for sym in &self.symbols {
            if matches!(sym.kind, SymKind::Sub | SymKind::Method)
                && crate::model::conventions::is_callable_sub_name(&sym.name, self.names())
            {
                // A lexical sub (`my sub helper`) is callable only inside
                // its declaring block, from its declaration down — offering
                // it file-wide completes a name that would not compile.
                if let SymbolDetail::Sub { lexical: true, .. } = &sym.detail {
                    // A lexical METHOD has no bare-call spelling at all — it
                    // dispatches only as `$invocant->&name`; the member lane
                    // (`complete_lexical_methods_at`) owns it.
                    if matches!(sym.kind, SymKind::Method) {
                        continue;
                    }
                    let enclosing = &self.scope(sym.scope).span;
                    let visible = (point.row, point.column)
                        >= (sym.span.start.row, sym.span.start.column)
                        && (point.row, point.column) <= (enclosing.end.row, enclosing.end.column);
                    if !visible {
                        continue;
                    }
                }
                candidates.push(CompletionCandidate {
                    label: sym.name.clone(),
                    kind: sym.kind,
                    is_static: false,
                    detail: Some(
                        if matches!(sym.kind, SymKind::Method) {
                            "method"
                        } else {
                            "sub"
                        }
                        .to_string(),
                    ),
                    insert_text: None,
                    sort_priority: PRIORITY_FILE_WIDE,
                    additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                });
            }
        }

        // Packages/classes
        for sym in &self.symbols {
            if matches!(sym.kind, SymKind::Package | SymKind::Class) {
                candidates.push(CompletionCandidate {
                    label: sym.name.clone(),
                    kind: sym.kind,
                    is_static: false,
                    detail: Some(
                        if matches!(sym.kind, SymKind::Class) {
                            "class"
                        } else {
                            "package"
                        }
                        .to_string(),
                    ),
                    insert_text: None,
                    sort_priority: PRIORITY_LESS_RELEVANT,
                    additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                });
            }
        }

        candidates
    }

    /// The `labels` a call to `callee` may still pass, less the `used`
    /// ones, each followed by `sep` as the language writes it.
    pub fn complete_call_labels(callee: &Callee, labels: &[String], used: &[String], sep: &str) -> Vec<CompletionCandidate> {
        let name = match &callee.input {
            HashKeyOwner::Input { name, .. } => &**name,
            _ => "",
        };
        labels
            .iter()
            .filter(|k| !used.iter().any(|u| u == *k))
            .map(|k| CompletionCandidate {
                label: format!("{}{}", k, sep.trim_end()),
                kind: SymKind::Variable,
                is_static: false,
                detail: Some(format!("{}({}{}…)", name, k, sep)),
                insert_text: Some(format!("{}{}", k, sep)),
                sort_priority: PRIORITY_LOCAL,
                additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
            })
            .collect()
    }

    /// Complete keyval args at a call site.
    /// Returns `key =>` completions for unused keys.
    pub fn complete_keyval_args(
        &self,
        call_name: &str,
        is_method: bool,
        invocant: Option<&str>,
        point: Point,
        used_keys: &HashSet<String>,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<CompletionCandidate> {
        // For constructor calls on a class, check for :param fields
        if crate::model::conventions::is_constructor_name(call_name) {
            if let Some(inv) = invocant {
                let classes = self.invocant_classes_in_scope(
                    inv,
                    self.scope_at(point).unwrap_or(ScopeId(0)),
                    point,
                    module_index,
                );
                let param_candidates = self.shared_members(&classes, |cn| self.class_param_completions(cn, used_keys));
                if !param_candidates.is_empty() {
                    return param_candidates;
                }
            }
        }

        // Find the sub definition (local or cross-file)
        // The keys every sub the call may dispatch to accepts.
        let subs = self.find_subs_for_call(call_name, is_method, invocant, point, module_index);
        super::class_queries::shared_candidates(subs.into_iter().map(|resolved| self.call_key_candidates(call_name, resolved, used_keys)))
    }

    fn call_key_candidates(&self, call_name: &str, resolved: ResolvedSub<'_>, used_keys: &HashSet<String>) -> Vec<CompletionCandidate> {
        match resolved {
            ResolvedSub::Local(sub_sym) => {
                if !matches!(sub_sym.detail, SymbolDetail::Sub { .. }) {
                    return Vec::new();
                }
                let params = self.params_of(sub_sym);

                // Pick the param that carries key=>value pairs:
                //   * slurpy `%opts` is the classic shape
                //   * final `$opts` scalar deref'd as a hashref in the
                //     body (`$opts->{…}`) is the same pattern — we
                //     collect the same way, just strip the `$` sigil
                //     when scanning the body. Previously only slurpy
                //     worked; every "options-hashref" sub missed out.
                let hashish = params
                    .iter()
                    .find(|p| p.pass == ParamPass::RestNamed)
                    .or_else(|| params
                        .last()
                        .filter(|p| !p.is_invocant() && p.name.starts_with('$')));
                let slurpy_name = match hashish {
                    Some(p) => {
                        if p.name.starts_with('%') || p.name.starts_with('$') || p.name.starts_with('@') {
                            &p.name[1..]
                        } else {
                            &p.name
                        }
                    }
                    None => return Vec::new(),
                };

                // Find hash key accesses for this param name within the sub's body scope
                let body_scope = self.find_body_scope(sub_sym);
                let keys = match body_scope {
                    Some(scope_id) => self.hash_keys_in_scope(slurpy_name, scope_id),
                    None => Vec::new(),
                };
                // Bail silently when the chosen scalar doesn't actually
                // get deref'd as a hash — the last-param heuristic is
                // loose; no accesses means "not an options param".
                if keys.is_empty() { return Vec::new(); }

                keys.into_iter()
                    .filter(|k| !used_keys.contains(k))
                    .map(|k| CompletionCandidate {
                        label: format!("{} =>", k),
                        kind: SymKind::Variable,
                        is_static: false,
                        detail: Some(format!("{}(%{})", call_name, slurpy_name)),
                        insert_text: Some(format!("{} => ", k)),
                        sort_priority: PRIORITY_LOCAL,
                        additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                    })
                    .collect()
            }
            ResolvedSub::CrossFile { input_keys, .. } => {
                input_keys.into_iter()
                    .filter(|k| !used_keys.contains(k))
                    .map(|k| CompletionCandidate {
                        label: format!("{} =>", k),
                        kind: SymKind::Variable,
                        is_static: false,
                        detail: Some(format!("{}()", call_name)),
                        insert_text: Some(format!("{} => ", k)),
                        sort_priority: PRIORITY_LOCAL,
                        additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                    })
                    .collect()
            }
        }
    }

    /// Signature info for a call (sub/method name): one per sub the call may
    /// dispatch to.
    pub fn signatures_for_call(
        &self,
        name: &str,
        is_method: bool,
        invocant: Option<&str>,
        point: Point,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<SignatureInfo> {
        self.find_subs_for_call(name, is_method, invocant, point, module_index)
            .into_iter()
            .filter_map(|resolved| self.signature_of(name, is_method, resolved))
            .collect()
    }

    /// The type the parameter at `i` of a call's signature takes: what its
    /// declaration states, else what the body makes of it by its end. A sub
    /// of another file answered both in its own file.
    pub fn taken_type(&self, sig: &SignatureInfo, i: usize, module_index: Option<&dyn CrossFileLookup>) -> Option<InferredType> {
        match &sig.param_types {
            Some(types) => types.get(i).cloned().flatten(),
            None => {
                let param = sig.params.get(i)?;
                self.param_declared_type(param, module_index).or_else(|| {
                    self.inferred_type_via_bag_ctx(&param.name, crate::model::witnesses::ReadPoint::position(sig.body_end), module_index)
                })
            }
        }
    }

    fn signature_of(&self, name: &str, is_method: bool, resolved: ResolvedSub<'_>) -> Option<SignatureInfo> {
        match resolved {
            ResolvedSub::Local(sub_sym) => {
                let sym_is_method = match &sub_sym.detail {
                    SymbolDetail::Sub { is_method, .. } => *is_method,
                    _ => return None,
                };

                let mut params = self.params_of(sub_sym).into_owned();
                let is_method = is_method
                    || sym_is_method
                    || params.first().is_some_and(ParamInfo::is_invocant);

                // Strip the implicit invocant from the display list: a
                // `method`'s, a plugin-marked framework invocant (`$c` for
                // helpers), or a guessed head the body reads as one.
                if params.first().is_some_and(ParamInfo::is_invocant) {
                    params.remove(0);
                }

                Some(SignatureInfo {
                    name: name.to_string(),
                    params,
                    is_method,
                    body_end: sub_sym.span.end,
                    param_types: None, // local — use inferred_type() with body_end
                })
            }
            ResolvedSub::CrossFile {
                params: cross_params,
                param_types: cross_param_types,
                is_method: cf_is_method,
                ..
            } => {
                let mut params: Vec<ParamInfo> = cross_params;
                let mut param_types: Vec<Option<InferredType>> = cross_param_types;

                let is_method = is_method
                    || cf_is_method
                    || params.first().is_some_and(ParamInfo::is_invocant);

                // Same invocant-strip as the local branch, settled by the
                // callee's own file (`SubInfo::params`).
                if params.first().is_some_and(ParamInfo::is_invocant) {
                    params.remove(0);
                    if !param_types.is_empty() {
                        param_types.remove(0);
                    }
                }

                Some(SignatureInfo {
                    name: name.to_string(),
                    params,
                    is_method,
                    body_end: Point::new(0, 0),
                    param_types: Some(param_types),
                })
            }
        }
    }

    // ---- Internal completion helpers ----

    /// Find a sub/method by name, optionally scoped to the classes its receiver
    /// may be: one per class that defines it, else the name fallbacks.
    /// `ResolvedSub::Local` for same-file symbols, `ResolvedSub::CrossFile`
    /// for inherited methods and imported functions found via `ModuleIndex`.
    fn find_subs_for_call<'s>(
        &'s self,
        name: &str,
        is_method: bool,
        invocant: Option<&str>,
        point: Point,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<ResolvedSub<'s>> {
        let scope = self.scope_at(point).unwrap_or(ScopeId(0));
        // A fully-qualified / SUPER call token (`$o->Foo::Bar::m`, `SUPER::m`)
        // names its dispatch class explicitly — split it so lookups use the
        // bare tail scoped to the qualifier, overriding the invocant-derived
        // class (Perl ignores the invocant's class for the lookup). SUPER
        // resolves over the enclosing package's parent MRO.
        let token = crate::model::conventions::MethodToken::parse(name);
        let name = token.name();
        let fq_class = match token {
            crate::model::conventions::MethodToken::Super(tail) => self
                .enclosing_class_for_scope(scope)
                .and_then(|e| self.resolve_super_method(&e, tail, module_index))
                .map(|r| r.class().to_string()),
            t => t.literal_package().map(str::to_string),
        };
        // Resolve the classes for scoped lookup
        let classes: ReceiverClasses = match (fq_class, invocant) {
            (Some(fq), _) => [fq].into_iter().collect(),
            (None, Some(inv)) if is_method => self.invocant_classes_in_scope(inv, scope, point, module_index),
            _ => ReceiverClasses::default(),
        };

        // Inheritance-aware class-scoped lookup first: the sub each class the
        // receiver may be dispatches to, one per arm that defines it.
        let per_class: Vec<ResolvedSub<'s>> = classes
            .iter()
            .filter_map(|cn| match self.resolve_method_in_ancestors(cn, name, module_index)? {
                MethodResolution::Local { sym_id, .. } => Some(ResolvedSub::Local(self.symbol(sym_id))),
                MethodResolution::CrossFile { ref class, .. } => {
                    // Symbol-disambiguated: the candidate defining `name`.
                    let idx = module_index?;
                    let cached = idx.candidate_defining_sub(class, name)?;
                    let whole = idx.bag_present(&cached);
                    whole.sub_info_view(name).map(|sub_info| cross_file_resolved(&sub_info, Some(idx)))
                }
            })
            .collect();
        if !per_class.is_empty() {
            return per_class;
        }

        // Fallback: any local sub/method with that name
        for &sid in self.symbols_named(name) {
            let sym = self.symbol(sid);
            if matches!(sym.kind, SymKind::Sub | SymKind::Method) {
                return vec![ResolvedSub::Local(sym)];
            }
        }

        // Fallback: imported function via ModuleIndex. Resolution routes
        // through `imported_names` — the SAME bound-set evaluator the
        // unresolved-function diagnostic reads (symbols.rs) — so goto-def and
        // the diagnostic can never disagree on whether a name is brought in by
        // this `use`. A bare `use M;` binds `@EXPORT`; `:tag` binds the tag's
        // members; `-as` binds local→origin; `use M ();` binds nothing.
        if !is_method {
            if let Some(idx) = module_index {
                if let Some((module, remote)) = self.imported_callable(name, point, idx) {
                    // The name may be defined in the directly-`use`d module
                    // or in a module it re-exports. `defining_module_cached`
                    // chases the same re-export edges (seen-set bounded);
                    // the candidate pick covers a split module's own subs.
                    if let Some(cached) = idx
                        .defining_module_cached(&module, &remote)
                        .or_else(|| idx.candidate_defining_sub(&module, &remote))
                    {
                        let whole = idx.bag_present(&cached);
                        if let Some(sub_info) = whole.sub_info_view(&remote) {
                            return vec![cross_file_resolved(&sub_info, Some(idx))];
                        }
                    }
                }
            }
        }

        Vec::new()
    }

    /// The key group a def names by the variable's bare spelling, for a
    /// variable no declaration in view resolves.
    fn key_group_spelled(&self, var_text: &str) -> Option<HashKeyOwner> {
        let bare_name = self.names().strip_sigils(var_text);
        self.symbols.iter().find_map(|sym| match &sym.detail {
            SymbolDetail::HashKeyDef { owner: owner @ HashKeyOwner::Variable { name, .. }, .. }
                if self.names().strip_sigils(name) == bare_name =>
            {
                Some(owner.clone())
            }
            _ => None,
        })
    }

    /// Collect :param field names from a core class as keyval completions.
    fn class_param_completions(
        &self,
        class_name: &str,
        used_keys: &HashSet<String>,
    ) -> Vec<CompletionCandidate> {
        let mut candidates = Vec::new();
        for sym in &self.symbols {
            if matches!(sym.kind, SymKind::Field) {
                if let SymbolDetail::Field { .. } = sym.detail {
                    if sym.flags.contains(SymbolFlags::PARAM) {
                        // Check this field belongs to the class
                        if self.symbol_in_class(sym.id, class_name) {
                            let key = sym.bare_name().to_string();
                            if !used_keys.contains(&key) {
                                candidates.push(CompletionCandidate {
                                    label: format!("{} =>", key),
                                    kind: SymKind::Variable,
                                    is_static: false,
                                    detail: Some(format!("{}->new(:param)", class_name)),
                                    insert_text: Some(format!("{} => ", key)),
                                    sort_priority: PRIORITY_LOCAL,
                    additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                                });
                            }
                        }
                    }
                }
            }
        }
        candidates
    }

    /// Find hash key names accessed via a variable in a specific scope.
    fn hash_keys_in_scope(&self, var_bare_name: &str, scope_id: ScopeId) -> Vec<String> {
        let scope_span = &self.scopes[scope_id.0 as usize].span;
        let mut keys = Vec::new();
        let mut seen = HashSet::new();

        for r in self.refs() {
            if let RefKind::HashKeyAccess { ref var_text, .. } = r.kind {
                // Check the var_text's bare name matches
                let ref_bare = if var_text.starts_with('$')
                    || var_text.starts_with('@')
                    || var_text.starts_with('%')
                {
                    &var_text[1..]
                } else {
                    var_text.as_str()
                };
                if ref_bare == var_bare_name && contains_point(scope_span, r.span.start) {
                    if !seen.contains(&r.target_name) {
                        seen.insert(r.target_name.clone());
                        keys.push(r.target_name.clone());
                    }
                }
            }
        }

        keys
    }
}

/// Generate cross-sigil completion candidates for a variable.
fn generate_cross_sigil_candidates(
    bare_name: &str,
    decl_sigil: char,
    requested_sigil: char,
    detail: Option<String>,
    priority: u8,
    out: &mut Vec<CompletionCandidate>,
) {
    match requested_sigil {
        '$' => {
            if decl_sigil == '$' {
                out.push(CompletionCandidate {
                    label: format!("${}", bare_name),
                    kind: SymKind::Variable,
                    is_static: false,
                    detail: detail.clone(),
                    insert_text: Some(bare_name.to_string()),
                    sort_priority: priority,
                    additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                });
            }
            if decl_sigil == '@' {
                out.push(CompletionCandidate {
                    label: format!("${}[]", bare_name),
                    kind: SymKind::Variable,
                    is_static: false,
                    detail: detail.clone().or(Some(format!("@{}", bare_name))),
                    insert_text: Some(format!("{}[", bare_name)),
                    sort_priority: priority,
                    additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                });
                out.push(CompletionCandidate {
                    label: format!("$#{}", bare_name),
                    kind: SymKind::Variable,
                    is_static: false,
                    detail: detail
                        .clone()
                        .or(Some(format!("last index of @{}", bare_name))),
                    insert_text: Some(format!("#{}", bare_name)),
                    sort_priority: priority.saturating_add(1),
                    additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                });
            }
            if decl_sigil == '%' {
                out.push(CompletionCandidate {
                    label: format!("${}{{}}", bare_name),
                    kind: SymKind::Variable,
                    is_static: false,
                    detail: detail.clone().or(Some(format!("%{}", bare_name))),
                    insert_text: Some(format!("{}{{", bare_name)),
                    sort_priority: priority,
                    additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                });
            }
        }
        '@' => {
            if decl_sigil == '@' {
                out.push(CompletionCandidate {
                    label: format!("@{}", bare_name),
                    kind: SymKind::Variable,
                    is_static: false,
                    detail: detail.clone(),
                    insert_text: Some(bare_name.to_string()),
                    sort_priority: priority,
                    additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                });
                out.push(CompletionCandidate {
                    label: format!("@{}[]", bare_name),
                    kind: SymKind::Variable,
                    is_static: false,
                    detail: Some("array slice".to_string()),
                    insert_text: Some(format!("{}[", bare_name)),
                    sort_priority: priority.saturating_add(1),
                    additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                });
            }
            if decl_sigil == '%' {
                out.push(CompletionCandidate {
                    label: format!("@{}{{}}", bare_name),
                    kind: SymKind::Variable,
                    is_static: false,
                    detail: detail.clone().or(Some("hash slice".to_string())),
                    insert_text: Some(format!("{}{{", bare_name)),
                    sort_priority: priority,
                    additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                });
            }
        }
        '%' => {
            if decl_sigil == '%' {
                out.push(CompletionCandidate {
                    label: format!("%{}", bare_name),
                    kind: SymKind::Variable,
                    is_static: false,
                    detail: detail.clone(),
                    insert_text: Some(bare_name.to_string()),
                    sort_priority: priority,
                    additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                });
                out.push(CompletionCandidate {
                    label: format!("%{}{{}}", bare_name),
                    kind: SymKind::Variable,
                    is_static: false,
                    detail: Some("hash kv slice".to_string()),
                    insert_text: Some(format!("{}{{", bare_name)),
                    sort_priority: priority.saturating_add(1),
                    additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                });
            }
            if decl_sigil == '@' {
                out.push(CompletionCandidate {
                    label: format!("%{}[]", bare_name),
                    kind: SymKind::Variable,
                    is_static: false,
                    detail: Some("array kv slice".to_string()),
                    insert_text: Some(format!("{}[", bare_name)),
                    sort_priority: priority,
                    additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                });
            }
        }
        _ => {}
    }
}

// ---- Helpers ----

pub(crate) fn contains_point(span: &Span, point: Point) -> bool {
    (span.start.row < point.row || (span.start.row == point.row && span.start.column <= point.column))
        && (point.row < span.end.row || (point.row == span.end.row && point.column <= span.end.column))
}

/// Strip the implicit invocant param from a handler signature so hover
/// and sig help don't include the `$self` the user never types.
pub(super) fn display_handler_params(params: &[ParamInfo]) -> Vec<String> {
    params
        .iter()
        .filter(|p| !p.is_invocant())
        .map(|p| p.name.clone())
        .collect()
}

pub(super) fn source_line_at(source: &str, row: usize) -> &str {
    source.lines().nth(row).unwrap_or("")
}

/// Format a cross-file method signature from a SubInfo view.
pub(super) fn format_cross_file_signature(method_name: &str, sub_info: &SubInfo<'_>) -> String {
    let params = sub_info.params();
    if params.is_empty() {
        format!("sub {}()", method_name)
    } else {
        let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
        format!("sub {}({})", method_name, names.join(", "))
    }
}

/// Build a `ResolvedSub::CrossFile` from a SubInfo view, snapshotting owned data.
fn cross_file_resolved(sub_info: &SubInfo<'_>, idx: Option<&dyn CrossFileLookup>) -> ResolvedSub<'static> {
    let params: Vec<ParamInfo> = sub_info.params().to_vec();
    let param_types: Vec<Option<InferredType>> = params
        .iter()
        .map(|p| sub_info.param_inferred_type(&p.name, idx))
        .collect();
    ResolvedSub::CrossFile {
        params,
        param_types,
        is_method: sub_info.is_method(),
        input_keys: sub_info.input_keys().to_vec(),
    }
}

/// A language's words for a rendering, consulted per part at render time
/// instead of re-tokenizing the rendered label (rule #13).
pub trait TypeWords {
    /// The language's spelling for an engine type tag
    /// (`LanguageConventions::type_label`): `Some` renders the language's
    /// own word, `None` keeps the engine's. Class names never pass through
    /// it — they are identities, not vocabulary.
    fn tag(&self, tag: &str) -> Option<String>;

    /// How a label writes a reference back to the recursion's shape that
    /// `name` is the value of (`LanguageConventions::back_reference`);
    /// `None` writes the formal binder (`μT1. … T1`).
    fn back_reference(&self, _name: &super::RecName) -> Option<String> {
        None
    }

    /// How the language writes a container of this kind
    /// (`LanguageConventions::carrier_spelling`); `None` keeps the
    /// engine's spelling.
    fn carrier(&self, _kind: CarrierKind) -> Option<CarrierSpelling> {
        None
    }
}

/// A tag map alone: back-references stay formal.
impl<F: Fn(&str) -> Option<String>> TypeWords for F {
    fn tag(&self, tag: &str) -> Option<String> {
        self(tag)
    }
}

pub type TypeVocab<'a> = &'a dyn TypeWords;

/// The engine's own words: every tag as the engine names it, every
/// back-reference formal.
pub struct EngineWords;

impl TypeWords for EngineWords {
    fn tag(&self, _: &str) -> Option<String> {
        None
    }
}

/// The engine's own rendering — every tag spelled as the engine names it.
pub(crate) fn format_inferred_type(ty: &InferredType) -> String {
    format_type_with(ty, &EngineWords)
}

pub(crate) fn format_type_with(ty: &InferredType, vocab: TypeVocab) -> String {
    format_type_in(ty, vocab, TypeDetail::Label)
}

pub(crate) fn format_type_in(ty: &InferredType, vocab: TypeVocab, detail: TypeDetail) -> String {
    type_label_in(ty, vocab, detail).to_string()
}

/// A type's rendering as its parts: the text of `format_type_in`, with each
/// piece that names something declared carrying what it names.
pub(crate) fn type_label_in(ty: &InferredType, vocab: TypeVocab, detail: TypeDetail) -> TypeLabel {
    TypeRender::new(vocab, detail).render(ty)
}

/// A rendered type, in the order it reads: what a human surface writes,
/// piece by piece. Its text is its parts' text in order (`Display`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TypeLabel(Vec<LabelPart>);

/// A piece of a [`TypeLabel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelPart {
    Text(String),
    /// Text that names something declared: a class, or the variable or
    /// callable a recursion's back-reference is the value of.
    Named { text: String, target: LabelTarget },
}

/// What a [`LabelPart::Named`] names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelTarget {
    /// The declaration a recursion's back-reference is written by
    /// (`DefName`), as the pass that closed it saw it.
    Site(super::DeclSite),
    /// The class a value of this type dispatches on
    /// (`FileAnalysis::dispatch_class_of`): a `ClassName`, or a `Row`
    /// whose moniker the index resolves.
    Class(InferredType),
}

impl TypeLabel {
    pub fn text(text: impl Into<String>) -> TypeLabel {
        TypeLabel(vec![LabelPart::Text(text.into())])
    }

    pub fn named(text: impl Into<String>, target: LabelTarget) -> TypeLabel {
        TypeLabel(vec![LabelPart::Named { text: text.into(), target }])
    }

    /// A class's name, naming the class.
    fn class(name: &str) -> TypeLabel {
        TypeLabel::named(name, LabelTarget::Class(InferredType::ClassName(name.to_string())))
    }

    pub fn parts(&self) -> &[LabelPart] {
        &self.0
    }

    /// Whether any piece names something.
    pub fn names_any(&self) -> bool {
        self.0.iter().any(|p| matches!(p, LabelPart::Named { .. }))
    }

    pub fn push_str(&mut self, text: &str) {
        match self.0.last_mut() {
            Some(LabelPart::Text(t)) => t.push_str(text),
            _ => self.0.push(LabelPart::Text(text.to_string())),
        }
    }

    pub fn push(&mut self, other: TypeLabel) {
        let mut parts = other.0.into_iter();
        if let Some(first) = parts.next() {
            match first {
                LabelPart::Text(t) => self.push_str(&t),
                named => self.0.push(named),
            }
        }
        self.0.extend(parts);
    }

    /// `self`, then `other`.
    pub fn then(mut self, other: TypeLabel) -> TypeLabel {
        self.push(other);
        self
    }

    /// `self`, then `text`.
    pub fn then_str(mut self, text: &str) -> TypeLabel {
        self.push_str(text);
        self
    }

    fn join(labels: impl IntoIterator<Item = TypeLabel>, sep: &str) -> TypeLabel {
        let mut out = TypeLabel::default();
        for (i, l) in labels.into_iter().enumerate() {
            if i > 0 {
                out.push_str(sep);
            }
            out.push(l);
        }
        out
    }

    /// `open`, the `inner` labels joined by `sep`, `close`.
    fn wrapped(open: &str, inner: impl IntoIterator<Item = TypeLabel>, sep: &str, close: &str) -> TypeLabel {
        TypeLabel::text(open).then(TypeLabel::join(inner, sep)).then_str(close)
    }
}

impl std::fmt::Display for TypeLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for p in &self.0 {
            match p {
                LabelPart::Text(t) | LabelPart::Named { text: t, .. } => f.write_str(t)?,
            }
        }
        Ok(())
    }
}

/// How much of a shape a rendering writes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TypeDetail {
    /// Every key at every depth (`--dump-package`).
    Whole,
    /// A label beside code (hover, signatures, completion detail): a
    /// shape's first `KEYS_SHOWN` keys with their values, `SHAPES_NESTED`
    /// levels deep.
    Label,
    /// A hint inside the line (inlay): a shape's keys without their
    /// values, so it fits the width an editor gives a hint. Hover on the
    /// same name carries the values.
    Brief,
}

/// A type with every key of every shape written out, however deep:
/// `{ type: String, of: T1 }`. What `--dump-package` prints beside the
/// label, which elides.
pub(crate) fn format_type_shape(ty: &InferredType) -> String {
    TypeRender::new(&EngineWords, TypeDetail::Whole).render(ty).to_string()
}

/// One rendering of a type. A value that holds itself is never unrolled: a
/// label writes a reference back to a shape by what the shape is the value
/// of, where the recursion knows and the language spells it
/// (`{ head: Numeric, tail: $n }`), and otherwise — and always written
/// whole — with its binder (`μT1. { head: Numeric, tail: T1 }`).
///
/// Written whole, a shape the value holds more than once is written once
/// and named (`S1`, listed after `where`), so the text is linear in the
/// value however it shares. A label is one line beside code, so it writes
/// a shape's first `KEYS_SHOWN` keys and `SHAPES_NESTED` levels of shapes,
/// and `…` for the rest: `{ name: String, limits: { depth: Numeric, burst: {…} }, … }`.
struct TypeRender<'v> {
    vocab: TypeVocab<'v>,
    detail: TypeDetail,
    /// How many written shapes enclose the type being written.
    depth: usize,
    /// The shapes of a recursion being written, outermost first.
    open: Vec<(usize, u32)>,
    /// How many times the rendering reaches each shared list, and each
    /// shape of a recursion (by its defs and its place in them).
    reached: std::collections::HashMap<(usize, u32), u32>,
    /// The name of each one reached more than once, once it has one.
    names: std::collections::HashMap<(usize, u32), TypeLabel>,
    defs: Vec<(String, TypeLabel)>,
    /// The recursions the rendering is inside, innermost last: what a
    /// back-reference refers into.
    inside: Vec<super::Recursion>,
    /// Each recursion's shapes by value, and where each one seen lies
    /// (`def_key`).
    defs_by_value: std::collections::HashMap<super::types::Shared<InferredType>, usize>,
    same_defs: std::collections::HashMap<usize, usize>,
    recursions: usize,
    /// Each back-reference written by what its shape is the value of, by
    /// the text: two shapes written alike would read as one.
    friendly: std::collections::HashMap<String, (usize, u32)>,
}

/// Written slots, then any number of values nothing types: a tuple code
/// out of sight may have added to.
fn open_tuple(seq: &super::Seq) -> bool {
    !seq.prefix().is_empty() && seq.suffix().is_empty() && matches!(seq.rest(), [one] if matches!(*one.term(), InferredType::Unknown))
}

/// A shared list's key in the tables: no recursion has this many shapes.
const LIST: u32 = u32::MAX;

impl<'v> TypeRender<'v> {
    fn new(vocab: TypeVocab<'v>, detail: TypeDetail) -> Self {
        TypeRender {
            vocab,
            detail,
            depth: 0,
            open: Vec::new(),
            reached: Default::default(),
            names: Default::default(),
            defs: Vec::new(),
            inside: Vec::new(),
            defs_by_value: Default::default(),
            same_defs: Default::default(),
            recursions: 0,
            friendly: Default::default(),
        }
    }

    fn render(mut self, ty: &InferredType) -> TypeLabel {
        // A value that is a recursion read one level out is written as the
        // recursion.
        let held = super::types::Held::new(ty.clone());
        self.count(held.term());
        let mut out = self.fmt_held(&held);
        if !self.defs.is_empty() {
            let defs = std::mem::take(&mut self.defs);
            out.push_str(" where ");
            out.push(TypeLabel::join(defs.into_iter().map(|(n, d)| TypeLabel::text(format!("{n} = ")).then(d)), "; "));
        }
        out
    }

    fn tag(&self, t: &str) -> String {
        self.vocab.tag(t).unwrap_or_else(|| t.to_string())
    }

    fn tag_label(&self, t: &str) -> TypeLabel {
        TypeLabel::text(self.tag(t))
    }

    /// The language's spelling for a container a type is, when it has one.
    fn carrier_of(&self, ty: &InferredType) -> Option<(CarrierKind, CarrierSpelling)> {
        let kind = match ty {
            InferredType::Sequence(seq) if seq.prefix().is_empty() && seq.suffix().is_empty() && seq.rest().len() == 1 => {
                CarrierKind::List
            }
            InferredType::Sequence(seq) if seq.rest().is_empty() || open_tuple(seq) => CarrierKind::Tuple,
            InferredType::HashWithKeys { keys, rest: Some(rest), .. }
                if keys.is_empty()
                    && !(matches!(rest.key.term(), InferredType::Unknown)
                        && matches!(rest.value.term(), InferredType::Unknown)) =>
            {
                CarrierKind::Map
            }
            InferredType::HashWithKeys { keys, .. } if !keys.is_empty() => CarrierKind::Shape,
            _ => return None,
        };
        self.vocab.carrier(kind).map(|sp| (kind, sp))
    }

    fn first_reach(&mut self, key: (usize, u32)) -> bool {
        let n = self.reached.entry(key).or_insert(0);
        *n += 1;
        *n == 1
    }

    /// Count what the rendering will go through, each one's parts once.
    fn count(&mut self, ty: &InferredType) {
        crate::util::stack::with_stack_headroom(|| self.count_node(ty))
    }

    fn count_node(&mut self, ty: &InferredType) {
        match ty {
            // A label's shapes are bounded by its elision and never named,
            // so each is gone through wherever it is written.
            InferredType::HashWithKeys { rest: Some(rest), .. } if self.carrier_of(ty).is_some_and(|(k, _)| k == CarrierKind::Map) => {
                let (_, sp) = self.carrier_of(ty).expect("guarded");
                if sp.writes_key {
                    self.count(rest.key.term());
                }
                self.count(rest.value.term());
            }
            InferredType::HashWithKeys { keys, .. } => {
                if self.writes_values() && !self.elided() && (!self.whole() || self.first_reach((keys.addr(), LIST))) {
                    self.depth += 1;
                    keys.iter().take(self.keys_shown()).filter_map(|(_, v)| v.as_ref()).for_each(|t| self.count(t.term()));
                    self.depth -= 1;
                }
            }
            InferredType::Sequence(seq) => {
                let elems = seq.slots();
                if self.first_reach((elems.addr(), LIST)) {
                    elems.iter().take(SEQUENCE_SHOWN).for_each(|t| self.count(t.term()));
                }
            }
            InferredType::Parametric(ParametricType::Instance { args, .. }) => args.iter().for_each(|t| self.count(t)),
            InferredType::Union(arms) => arms.iter().for_each(|t| self.count(t)),
            InferredType::TypeConstraintOf(Some(t))
            | InferredType::Optional(t)
            | InferredType::Open(t)
            | InferredType::Hopefully(t) => self.count(t),
            InferredType::Branded { base, .. } => self.count(base),
            InferredType::Rec(r) => self.count_def(r.clone(), r.root()),
            InferredType::RecVar(i) => {
                if let Some(r) = self.inside.last().cloned() {
                    self.count_def(r, i.get());
                }
            }
            _ => {}
        }
    }

    /// The key of a recursion's shape: a recursion is known by its value,
    /// so two that are equal are one in the text wherever each lies. Which
    /// answers share their storage is the memo's business, not the label's.
    fn def_key(&mut self, r: &super::Recursion, i: u32) -> (usize, u32) {
        let addr = r.defs().addr();
        let known = match self.same_defs.get(&addr) {
            Some(&known) => known,
            None => {
                let known = *self.defs_by_value.entry(r.defs().clone()).or_insert(addr);
                self.same_defs.insert(addr, known);
                known
            }
        };
        (known, i)
    }

    fn count_def(&mut self, r: super::Recursion, i: u32) {
        let key = self.def_key(&r, i);
        if self.elided() && !self.open.contains(&key) {
            return;
        }
        if self.first_reach(key) {
            let def = r.defs()[i as usize].clone();
            self.inside.push(r);
            self.open.push(key);
            self.count(&def);
            self.open.pop();
            self.inside.pop();
        }
    }

    /// Whether a label has no room left for a shape here. A reference back
    /// to a shape being written is its name, at any depth.
    fn elided(&self) -> bool {
        !self.whole() && self.depth >= SHAPES_NESTED
    }

    fn whole(&self) -> bool {
        self.detail == TypeDetail::Whole
    }

    fn writes_values(&self) -> bool {
        self.detail != TypeDetail::Brief
    }

    fn keys_shown(&self) -> usize {
        if self.whole() { usize::MAX } else { KEYS_SHOWN }
    }

    /// A list's text: in place where the value holds it once, else its name.
    fn shared(&mut self, addr: usize, nests: bool, text: impl FnOnce(&mut Self) -> TypeLabel) -> TypeLabel {
        if !nests || self.reached.get(&(addr, LIST)).copied().unwrap_or(0) < 2 {
            return text(self);
        }
        if let Some(name) = self.names.get(&(addr, LIST)) {
            return name.clone();
        }
        let name = format!("S{}", self.defs.len() + 1);
        self.names.insert((addr, LIST), TypeLabel::text(name.clone()));
        // Listed in the order the names are first written, outermost first.
        let at = self.defs.len();
        self.defs.push((name.clone(), TypeLabel::default()));
        self.defs[at].1 = text(self);
        TypeLabel::text(name)
    }

    /// A shape of a recursion: written out where the text first reaches
    /// it, and by its name after — in a label the name of what the shape is
    /// the value of, with no binder, naming its declaration where the
    /// recursion knows it; else a binder's. One the text reaches once has
    /// no name to give.
    fn fmt_def(&mut self, r: super::Recursion, i: u32) -> TypeLabel {
        let key = self.def_key(&r, i);
        if self.elided() && !self.open.contains(&key) {
            return TypeLabel::text("…");
        }
        if let Some(name) = self.names.get(&key) {
            return name.clone();
        }
        let named = self.reached.get(&key).copied().unwrap_or(0) > 1;
        let friendly = (named && !self.whole())
            .then(|| r.name_of(i).and_then(|n| self.vocab.back_reference(&n.name).map(|text| (text, n.site.clone()))))
            .flatten()
            .filter(|(f, _)| self.friendly.get(f).is_none_or(|k| *k == key));
        let binder = match friendly {
            Some((f, site)) => {
                self.friendly.insert(f.clone(), key);
                let name = match site {
                    Some(site) => TypeLabel::named(f, LabelTarget::Site(site)),
                    None => TypeLabel::text(f),
                };
                self.names.insert(key, name);
                None
            }
            None => named.then(|| {
                self.recursions += 1;
                let name = format!("T{}", self.recursions);
                self.names.insert(key, TypeLabel::text(name.clone()));
                name
            }),
        };
        let def = r.defs()[i as usize].clone();
        self.inside.push(r);
        self.open.push(key);
        let body = self.fmt(&def);
        self.open.pop();
        self.inside.pop();
        match binder {
            Some(name) => TypeLabel::text(format!("μ{name}. ")).then(body),
            None => body,
        }
    }

    /// A slot's value as written: its term, and the mark of a slot not
    /// proven present around it.
    fn fmt_held(&mut self, held: &super::types::Held) -> TypeLabel {
        let label = self.fmt(held.term());
        match held.is_hoped() {
            true => TypeLabel::wrapped(&format!("{}<", self.tag("Hopefully")), [label], "", ">"),
            false => label,
        }
    }

    fn fmt(&mut self, ty: &InferredType) -> TypeLabel {
        crate::util::stack::with_stack_headroom(|| self.fmt_node(ty))
    }

    fn fmt_node(&mut self, ty: &InferredType) -> TypeLabel {
        match ty {
            InferredType::ClassName(name) => TypeLabel::class(name),
            InferredType::FirstParam { package } => TypeLabel::class(package),
            InferredType::HashRef => self.tag_label("HashRef"),
            InferredType::HashWithKeys { rest: Some(rest), .. } if self.carrier_of(ty).is_some_and(|(k, _)| k == CarrierKind::Map) => {
                let (_, sp) = self.carrier_of(ty).expect("guarded");
                let mut parts = Vec::new();
                if sp.writes_key {
                    parts.push(self.fmt_held(&rest.key));
                }
                parts.push(self.fmt_held(&rest.value));
                TypeLabel::wrapped(sp.open, parts, ", ", sp.close)
            }
            // A label with no key to write names the kind of value.
            InferredType::HashWithKeys { keys, .. } if !self.whole() && keys.is_empty() => self.tag_label("HashRef"),
            InferredType::HashWithKeys { .. } if self.elided() => TypeLabel::text("{…}"),
            InferredType::HashWithKeys { keys, rest, .. } => {
                let nests = self.whole() && keys.iter().any(|(_, v)| v.as_ref().is_some_and(|t| holds_list(t.term())));
                self.shared(keys.addr(), nests, |r| {
                    let shown = r.keys_shown();
                    r.depth += 1;
                    let mut parts: Vec<TypeLabel> = keys
                        .iter()
                        .take(shown)
                        .map(|(k, v)| match v {
                            Some(t) if r.writes_values() => {
                                TypeLabel::text(format!("{k}: ")).then(r.fmt_held(t))
                            }
                            _ => TypeLabel::text(k.clone()),
                        })
                        .collect();
                    r.depth -= 1;
                    if rest.is_some() || keys.len() > shown {
                        parts.push(TypeLabel::text("…"));
                    }
                    match r.vocab.carrier(CarrierKind::Shape) {
                        Some(sp) => TypeLabel::wrapped(sp.open, parts, ", ", sp.close),
                        None => TypeLabel::wrapped("{ ", parts, ", ", " }"),
                    }
                })
            }
            InferredType::ArrayRef => self.tag_label("ArrayRef"),
            InferredType::CodeRef { .. } => self.tag_label("CodeRef"),
            InferredType::Regexp => self.tag_label("Regexp"),
            InferredType::Numeric => self.tag_label("Numeric"),
            InferredType::String | InferredType::RefTagOf { .. } => self.tag_label("String"),
            InferredType::Parametric(p) => parametric_label(p, self.vocab),
            InferredType::Sequence(seq) => {
                let carrier = self.carrier_of(ty);
                let elems = seq.slots();
                // Angle brackets, not `[...]` — markdown renderers treat
                // bracketed text as link syntax and either swallow it
                // or render it as a broken link. Matches the
                // `Parametric<T1, T2>` style.
                // Elide long tuples — a 64-slot literal's hover shouldn't be
                // a wall of element types.
                let nests = elems.iter().take(SEQUENCE_SHOWN).any(|t| holds_list(t.term()));
                self.shared(elems.addr(), nests, |r| {
                    // A list of one type writes the type once, no `…`.
                    if let Some((CarrierKind::List, sp)) = carrier {
                        return TypeLabel::wrapped(sp.open, [r.fmt_held(&seq.rest()[0])], "", sp.close);
                    }
                    let rest = seq.prefix().len()..seq.prefix().len() + seq.rest().len();
                    // A tuple with room past its slots ends as the
                    // language's open shape does.
                    let open_end = carrier.is_some() && open_tuple(seq);
                    let mut parts: Vec<TypeLabel> = elems
                        .iter()
                        .take(SEQUENCE_SHOWN)
                        .enumerate()
                        .map(|(i, e)| {
                            if open_end && i + 1 == rest.end {
                                return TypeLabel::text("…");
                            }
                            let label = r.fmt_held(e);
                            if !rest.is_empty() && i + 1 == rest.end {
                                // An open rest slot ends in its own `…`:
                                // grouped, so the rest's reads apart from it.
                                let label = match e.term() {
                                    InferredType::Open(_) => TypeLabel::wrapped("(", [label], "", ")"),
                                    _ => label,
                                };
                                label.then_str("…")
                            } else {
                                label
                            }
                        })
                        .collect();
                    // The slots left out are counted, so the elision never
                    // reads as an open end; one among them ends the count.
                    if elems.len() > SEQUENCE_SHOWN {
                        let open = !rest.is_empty() && rest.end > SEQUENCE_SHOWN;
                        parts.push(TypeLabel::text(format!("{} more{}", elems.len() - SEQUENCE_SHOWN, if open { "…" } else { "" })));
                    }
                    match carrier {
                        Some((_, sp)) => TypeLabel::wrapped(sp.open, parts, ", ", sp.close),
                        None => TypeLabel::wrapped(&format!("{}<", r.tag("Sequence")), parts, ", ", ">"),
                    }
                })
            }
            InferredType::TypeConstraintOf(inner) => match inner {
                Some(i) => TypeLabel::wrapped(&format!("{}<", self.tag("TypeConstraint")), [self.fmt(i)], "", ">"),
                None => self.tag_label("TypeConstraint"),
            },
            InferredType::Branded { base, marks } => {
                let marks: Vec<String> = marks.iter().map(|m| format!("{}={}", m.key, m.value)).collect();
                self.fmt(base).then_str(&format!("<{}>", marks.join(", ")))
            }
            // A language with its own word for the null value writes an
            // optional as a union with it (php `?string` reads `string|null`).
            InferredType::Optional(inner) => match self.vocab.tag("Undef") {
                Some(null) => self.fmt(inner).then_str(&format!("|{null}")),
                None => TypeLabel::wrapped(&format!("{}<", self.tag("Maybe")), [self.fmt(inner)], "", ">"),
            },
            // Printed whether or not the lint that reads the mark is on: a
            // setting never changes a type.
            InferredType::Hopefully(inner) => TypeLabel::wrapped(
                &format!("{}<", self.tag("Hopefully")),
                [self.fmt(inner)],
                "",
                ">",
            ),
            InferredType::Undef => self.tag_label("Undef"),
            InferredType::Bool => self.tag_label("Bool"),
            InferredType::Unknown | InferredType::Pending { .. } | InferredType::Lazy(_) => self.tag_label("unknown"),
            InferredType::Never => self.tag_label("never"),
            InferredType::Union(arms) => {
                // two strings that name different subjects read alike
                let mut labels: Vec<TypeLabel> = Vec::with_capacity(arms.len());
                for a in arms.iter() {
                    let l = self.fmt(a);
                    if !labels.contains(&l) {
                        labels.push(l);
                    }
                }
                TypeLabel::join(labels, "|")
            }
            InferredType::Open(known) => self.fmt(known).then_str("|…"),
            InferredType::Rec(r) => self.fmt_def(r.clone(), r.root()),
            InferredType::RecVar(i) => match self.inside.last().cloned() {
                Some(r) => self.fmt_def(r, i.get()),
                None => self.tag_label("unknown"),
            },
        }
    }
}

/// How many of a tuple's slots a rendering writes.
const SEQUENCE_SHOWN: usize = 4;

/// How many of a shape's keys a label writes, and how many levels of
/// shapes inside one another.
const KEYS_SHOWN: usize = 4;
const SHAPES_NESTED: usize = 2;

fn holds_list(t: &InferredType) -> bool {
    t.any_node(&mut |t| matches!(t, InferredType::HashWithKeys { .. } | InferredType::Sequence(_)))
}

/// The outermost constructor of a type's rendering — the class for a
/// class, the base for a parametric, the engine tag for a container
/// (`Sequence`, `Maybe`, …) — asked of the type, never peeled back out of
/// its label. What `native_type_spellings` is keyed by.
pub(crate) fn format_type_root(ty: &InferredType) -> String {
    match ty {
        InferredType::ClassName(name) => name.clone(),
        InferredType::FirstParam { package } => package.clone(),
        InferredType::Parametric(ParametricType::ResultSet { base, .. })
        | InferredType::Parametric(ParametricType::Instance { base, .. }) => base.clone(),
        InferredType::Parametric(ParametricType::Row { moniker, .. }) => moniker.clone(),
        InferredType::Branded { base, .. } => format_type_root(base),
        InferredType::Sequence(_) => "Sequence".to_string(),
        InferredType::HashWithKeys { .. } => "HashRef".to_string(),
        InferredType::Rec(r) => format_type_root(&r.defs()[r.root() as usize]),
        InferredType::TypeConstraintOf(_) => "TypeConstraint".to_string(),
        InferredType::Optional(_) => "Maybe".to_string(),
        InferredType::Hopefully(_) => "Hopefully".to_string(),
        other => format_inferred_type(other),
    }
}

pub(super) fn format_parametric_type(p: &ParametricType) -> String {
    parametric_label(p, &EngineWords).to_string()
}

/// Presentation keeps the args (`b: Box<Widget>`) even though dispatch
/// projects the base; the args render through the same vocabulary. The
/// dispatch KEY is `exact_spelling`, which never takes a vocabulary.
pub(super) fn parametric_label(p: &ParametricType, vocab: TypeVocab) -> TypeLabel {
    match p {
        ParametricType::ResultSet { base, row } => {
            let row = TypeLabel::named(row.to_string(), LabelTarget::Class(row.row_type()));
            TypeLabel::class(base).then_str("<").then(row).then_str(">")
        }
        ParametricType::Row { moniker, .. } => {
            let row = TypeLabel::named(moniker.clone(), LabelTarget::Class(InferredType::Parametric(p.clone())));
            TypeLabel::text("Row<").then(row).then_str(">")
        }
        ParametricType::Instance { base, args } => {
            let args = args.iter().map(|a| type_label_in(a, vocab, TypeDetail::Label));
            TypeLabel::class(base).then(TypeLabel::wrapped("<", args, ", ", ">"))
        }
    }
}
