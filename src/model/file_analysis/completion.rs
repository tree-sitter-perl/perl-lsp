//! Completion + signature help: priority constants, candidate types, the
//! completion query methods and their helpers.

use crate::model::roots::RootMember;
use super::*;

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
pub enum MethodResolution {
    /// Found in a local class within this file.
    Local { class: String, sym_id: SymbolId },
    /// Found in another file, at the declaration `at`: `class`'s own, one a
    /// file of another package installs in it, or a plugin's, bridged to it.
    /// Every consumer reads that declaration and searches for none itself.
    /// `None` where `class` has the member by an import no file shows the
    /// source of.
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
    CrossFile { class: String, member: String, at: Option<Declared>, widened: bool, flags: SymbolFlags },
    /// Declared nowhere: the language gives it to every class
    /// (`model::roots`). `class` is the language's root class, else the one
    /// asked.
    Root { class: String, member: &'static RootMember },
}

impl MethodResolution {
    /// The class the method resolved on (every variant carries it).
    pub fn class(&self) -> &str {
        match self {
            MethodResolution::Local { class, .. }
            | MethodResolution::CrossFile { class, .. }
            | MethodResolution::Root { class, .. } => class,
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
        /// The names the callable takes as named arguments.
        input_keys: Vec<String>,
    },
    /// One the language gives every class.
    Root(&'static RootMember),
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
    /// The name is a class no statement of this file loads: accepting it
    /// needs a new `use module;`, `module` being the one that loads it
    /// (`CachedModule::loader_of`).
    Load { module: String },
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
    /// A member the language gives every class.
    pub fn of_root() -> Self {
        MemberRank { class_level: false, fits_receiver: false, declared: FileRole::Dependency, role: NameRole::Internal, depth: u16::MAX }
    }

    /// A member left out of the list until the typed prefix names it: an
    /// internal name a dependency declares is the dependency's business, and
    /// what every class has (`MemberRank::of_root`) says nothing of this one.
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

/// The text beside a candidate's label.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum CandidateDetail {
    Text(String),
    /// A method, whose text ends in its return type. Naming the method is a
    /// table lookup and typing it is a solve, so a list names every row and
    /// `FileAnalysis::typed_rows` types the ones a reader asks for.
    Method(MethodRow),
}

impl From<String> for CandidateDetail {
    fn from(text: String) -> Self {
        CandidateDetail::Text(text)
    }
}

impl From<&str> for CandidateDetail {
    fn from(text: &str) -> Self {
        CandidateDetail::Text(text.to_string())
    }
}

/// A method as a member list names it: found on `class`, declared by `from`
/// when an ancestor declares it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MethodRow {
    pub class: String,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

impl MethodRow {
    /// The row's text with no return type.
    pub fn place(&self) -> String {
        match &self.from {
            Some(from) => format!("{} (from {})", self.class, from),
            None => self.class.clone(),
        }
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
    pub detail: Option<CandidateDetail>,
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
pub struct SignatureInfo {
    pub name: String,
    pub params: Vec<ParamInfo>,
    /// End of the sub body — used to query inferred types for params.
    pub body_end: Point,
    /// Pre-resolved param types (for cross-file subs where body_end is meaningless).
    pub param_types: Option<Vec<Option<InferredType>>>,
}

impl SignatureInfo {
    /// What a member the language gives every class takes.
    pub fn of_root(name: &str, member: &RootMember) -> Self {
        let params = member.params();
        let param_types = Some(vec![None; params.len()]);
        SignatureInfo { name: name.to_string(), params, body_end: Point::new(0, 0), param_types }
    }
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
        for (name, ..) in crate::model::conventions::conventions_of(&self.language).runtime_variables() {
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

    /// The versions of this language a file can ask for that `prefix` starts,
    /// offered where a module's name is (`use |`): after the modules at hand,
    /// before those merely installed.
    pub fn complete_versions(&self, prefix: &str) -> Vec<CompletionCandidate> {
        use crate::model::conventions::{conventions_of, RuntimeVocabulary};
        conventions_of(&self.language)
            .runtime_words(&RuntimeVocabulary::Versions)
            .iter()
            .filter(|version| version.starts_with(prefix))
            .map(|version| CompletionCandidate {
                label: version.to_string(),
                kind: SymKind::Module,
                is_static: false,
                detail: Some("version".into()),
                insert_text: None,
                sort_priority: PRIORITY_BUILTIN,
                additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
            })
            .collect()
    }

    /// The methods a receiver that may be any of `classes` has: the ones
    /// every class has, inherited from other files too. `None` is a receiver
    /// of no known type.
    pub fn complete_methods(
        &self,
        classes: Option<&ReceiverClasses>,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<CompletionCandidate> {
        if let Some(classes) = classes {
            return self.shared_members(classes, |cn| self.complete_methods_for_class(cn, module_index));
        }

        // Untyped: native subs/methods in file, deduped by label.
        //
        // Plugin-synthesized entries are skipped on purpose. A plugin
        // emits Methods on specific classes (Mojo helpers on
        // Controller, DBIC accessors on the schema, etc.); without a
        // known receiver type we can't say which ones apply here.
        // Surfacing them blindly dumps framework noise onto every
        // untyped `$x->` call site. Native entries stay — those are
        // always valid candidates regardless of receiver.
        let mut seen = HashSet::<String>::new();
        self.listed_symbols()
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
                    .into(),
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
                detail: Some(detail.into()),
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
        let _pass = self.sweep_pass(module_index);
        let written = self.refs.every().filter(|r| r.access.is_write() && matches!(r.kind, RefKind::HashKeyAccess { .. }));
        for r in written {
            // A listed key is listed whoever else writes it: only a new one
            // asks whose it is.
            if seen.contains(&r.target_name) || !self.key_owner(r, module_index).any(|o| o.found_by(owner)) {
                continue;
            }
            seen.insert(r.target_name.clone());
            candidates.push(CompletionCandidate {
                label: r.target_name.clone(),
                kind: SymKind::Variable,
                is_static: false,
                detail: Some(detail_of(&r.target_name).into()),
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
            if let Some(at) = declaration_of(idx, package, name) {
                let fa = idx.whole_present(&at.module);
                for key in fa.hash_key_defs_for_owner(owner).into_iter().map(|d| d.name.clone()) {
                    if seen.insert(key.clone()) {
                        candidates.push(CompletionCandidate {
                            label: key.clone(),
                            kind: SymKind::Variable,
                            is_static: false,
                            detail: Some(format!("{}()->{{{}}}", name, key).into()),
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

    /// The keys the value `t` has: those of each class it may be of, with
    /// where they are declared, then those it states itself.
    pub fn complete_keys_of(&self, t: &InferredType, module_index: Option<&dyn CrossFileLookup>) -> Vec<CompletionCandidate> {
        let owners = KeyOwners::each(self.column_classes_of(t, module_index).into_iter().map(HashKeyOwner::Class));
        let mut keys = self.complete_hash_keys_for_owners(&owners, module_index);
        add_unnamed(&mut keys, Self::complete_stated_keys(t.stated_keys()));
        keys
    }

    /// The keys a value states, for a hash no name owns the keys of
    /// (`{ host => 1 }->{`, `\%h` held by another variable).
    pub fn complete_stated_keys(keys: Vec<&str>) -> Vec<CompletionCandidate> {
        keys.into_iter()
            .map(|key| CompletionCandidate {
                label: key.to_string(),
                kind: SymKind::Variable,
                is_static: false,
                detail: None,
                insert_text: None,
                sort_priority: PRIORITY_FILE_WIDE,
                additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
            })
            .collect()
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
        for sym in self.symbols.callables_named(sub_name) {
            let owners = self.sub_returned_keys_owner(sym.id, module_index);
            push_unique(self.complete_hash_keys_for_owners(&owners, module_index), &mut out, &mut seen);
        }
        let imported_owner = HashKeyOwner::Sub { package: None, name: sub_name.to_string() };
        push_unique(self.complete_hash_keys_for_owner(&imported_owner, module_index), &mut out, &mut seen);

        // Body-derived keys: if the sub has a final hashref-ish param
        // (`sub foo { my ($x, $opts) = @_; $opts->{priority} }`), the
        // key accesses in the body reveal the expected option names.
        // Mirror of `complete_keyval_args` but for the nested-hash-literal
        // call shape (`foo($x, { | })`) routed through HashKey context.
        for sym in self.symbols.callables_named(sub_name) {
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
                        detail: Some(format!("{}() option", sub_name).into()),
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
        for sym in self.symbols.every() {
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
                detail: Some("my method".into()),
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
        for sym in self.listed_symbols() {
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
                        .into(),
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
        for sym in self.symbols.every() {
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
                        .into(),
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
                detail: Some(format!("{}({}{}…)", name, k, sep).into()),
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
        receiver: Option<&WrittenReceiver>,
        point: Point,
        used_keys: &HashSet<String>,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<CompletionCandidate> {
        // For constructor calls on a class, check for :param fields
        if crate::model::conventions::is_constructor_name(call_name) {
            if receiver.is_some() {
                let classes = self.written_receiver_classes(receiver, module_index);
                let param_candidates = self.shared_members(&classes, |cn| self.class_param_completions(cn, used_keys));
                if !param_candidates.is_empty() {
                    return param_candidates;
                }
            }
        }

        // Find the sub definition (local or cross-file)
        // The keys every sub the call may dispatch to accepts.
        let subs = self.find_subs_for_call(call_name, is_method, receiver, point, module_index);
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
                        detail: Some(format!("{}(%{})", call_name, slurpy_name).into()),
                        insert_text: Some(format!("{} => ", k)),
                        sort_priority: PRIORITY_LOCAL,
                        additional_edits: vec![],
                import_fact: None,
                display_override: None,
                member_rank: None,
                    })
                    .collect()
            }
            ResolvedSub::Root(_) => Vec::new(),
            ResolvedSub::CrossFile { input_keys, .. } => {
                input_keys.into_iter()
                    .filter(|k| !used_keys.contains(k))
                    .map(|k| CompletionCandidate {
                        label: format!("{} =>", k),
                        kind: SymKind::Variable,
                        is_static: false,
                        detail: Some(format!("{}()", call_name).into()),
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
        receiver: Option<&WrittenReceiver>,
        point: Point,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<SignatureInfo> {
        self.find_subs_for_call(name, is_method, receiver, point, module_index)
            .into_iter()
            .filter_map(|resolved| self.signature_of(name, resolved, is_method))
            .collect()
    }

    /// The type the parameter at `i` of a call's signature takes: what its
    /// declaration states, else what the body makes of it by its end. A sub
    /// of another file answered both in its own file.
    pub fn taken_type(&self, sig: &SignatureInfo, i: usize, module_index: Option<&dyn CrossFileLookup>) -> Option<InferredType> {
        match &sig.param_types {
            Some(types) => types.get(i).cloned().flatten(),
            None => self.param_type_by(sig.params.get(i)?, sig.body_end, module_index),
        }
    }

    /// The type a parameter this file declares takes: what its declaration
    /// states, else what its body makes of it by `end`.
    pub fn param_type_by(&self, param: &ParamInfo, end: Point, module_index: Option<&dyn CrossFileLookup>) -> Option<InferredType> {
        let end = crate::model::witnesses::ReadPoint::position(end);
        self.param_declared_type(param, module_index).or_else(|| match self.param_symbol(param) {
            Some(sym) => self.place_type_whole(&self.declared_place(sym), end, module_index),
            None => self.variable_type_whole(&param.name, end, module_index),
        })
    }

    /// What `resolved` takes, less the receiver where the call supplies one
    /// (`has_receiver`): a method called as a function (`Cart::add $c, 1`)
    /// is passed it as any other argument.
    fn signature_of(&self, name: &str, resolved: ResolvedSub<'_>, has_receiver: bool) -> Option<SignatureInfo> {
        match resolved {
            ResolvedSub::Local(sub_sym) => {
                if !matches!(sub_sym.detail, SymbolDetail::Sub { .. }) {
                    return None;
                }

                let mut params = self.signature_params_of(sub_sym).into_owned();
                // Strip the implicit invocant from the display list: a
                // `method`'s, a plugin-marked framework invocant (`$c` for
                // helpers), or a guessed head.
                if has_receiver && params.first().is_some_and(ParamInfo::is_invocant) {
                    params.remove(0);
                }

                Some(SignatureInfo {
                    name: name.to_string(),
                    params,
                    body_end: sub_sym.span.end,
                    param_types: None, // local — use inferred_type() with body_end
                })
            }
            ResolvedSub::CrossFile {
                params: cross_params,
                param_types: cross_param_types,
                ..
            } => {
                let mut params: Vec<ParamInfo> = cross_params;
                let mut param_types: Vec<Option<InferredType>> = cross_param_types;

                // Same invocant-strip as the local branch, settled by the
                // callee's own file (`SubInfo::params`).
                if has_receiver && params.first().is_some_and(ParamInfo::is_invocant) {
                    params.remove(0);
                    if !param_types.is_empty() {
                        param_types.remove(0);
                    }
                }

                Some(SignatureInfo {
                    name: name.to_string(),
                    params,
                    body_end: Point::new(0, 0),
                    param_types: Some(param_types),
                })
            }
            ResolvedSub::Root(member) => Some(SignatureInfo::of_root(name, member)),
        }
    }

    // ---- Internal completion helpers ----

    /// Find a sub/method by name, optionally scoped to the classes its receiver
    /// may be: those each class that defines it may run, else the name
    /// fallbacks. More than one where files that only open a package each
    /// declare it (`other_declarations`).
    /// `ResolvedSub::Local` for same-file symbols, `ResolvedSub::CrossFile`
    /// for inherited methods and imported functions found via `ModuleIndex`.
    fn find_subs_for_call<'s>(
        &'s self,
        name: &str,
        is_method: bool,
        receiver: Option<&WrittenReceiver>,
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
        let classes: ReceiverClasses = match (fq_class, receiver) {
            (Some(fq), _) => [fq].into_iter().collect(),
            (None, receiver) if is_method => self.written_receiver_classes(receiver, module_index),
            _ => ReceiverClasses::default(),
        };

        // Inheritance-aware class-scoped lookup first: the sub each class the
        // receiver may be dispatches to, one per arm that defines it.
        let there = |at: &Declared| {
            let idx = module_index?;
            let whole = idx.bag_present(&at.module);
            at.sub_info(&whole).map(|sub_info| cross_file_resolved(&sub_info, Some(idx)))
        };
        // The declaration a name was resolved to, then the others the call
        // may run.
        let here_and_others = |sym: &'s Symbol| -> Vec<ResolvedSub<'s>> {
            let others = self.others_of(sym, module_index);
            std::iter::once(ResolvedSub::Local(sym)).chain(others.iter().filter_map(there)).collect()
        };
        let there_and_others = |at: Declared| -> Vec<ResolvedSub<'s>> {
            let others = module_index.map(|idx| at.others(idx)).unwrap_or_default();
            std::iter::once(&at).chain(&others).filter_map(there).collect()
        };
        let per_class: Vec<ResolvedSub<'s>> = classes
            .anywhere()
            .filter_map(|cn| match self.method_run_by(self.resolve_method_in_ancestors(cn, name, module_index)?, module_index) {
                MethodResolution::Local { sym_id, .. } => Some(here_and_others(self.symbol(sym_id))),
                MethodResolution::CrossFile { at, .. } => at.map(there_and_others),
                MethodResolution::Root { member, .. } => Some(vec![ResolvedSub::Root(member)]),
            })
            .flatten()
            .collect();
        if !per_class.is_empty() {
            return per_class;
        }

        // A method whose receiver says no class is any of that name; a call
        // is the sub in the package it is written in.
        let here = if is_method { self.symbols.callables_named(name) } else { self.bare_callables(name, point) };
        // What is being typed has no ref to say so yet.
        let builtin = !is_method
            && crate::model::conventions::conventions_of(&self.language).runs_over_a_sub(name)
            && self.imports.binding(self.import_scope_at(point), name).is_none();
        if let Some(sym) = here.into_iter().next().filter(|_| !builtin) {
            return match self.defined_elsewhere(sym, module_index) {
                Some(at) => there_and_others(at),
                None => here_and_others(sym),
            };
        }

        // Another file's: what a `use` here brings, by the evaluator the
        // unknown-function warning reads (a bare `use M;` binds `@EXPORT`,
        // `:tag` the tag's members, `-as` local to origin, `use M ();`
        // nothing), else what the package has by any of its files.
        if !is_method {
            if let Some(idx) = module_index {
                let scope = self.import_scope_at(point);
                let named = self.imported_callable(name, scope, idx).or_else(|| self.package_callable(name, scope, module_index));
                if let Some(at) = named.and_then(|(module, remote)| declaration_of(idx, &module, &remote)) {
                    return there_and_others(at);
                }
            }
        }

        Vec::new()
    }

    /// The key group a def names by the variable's bare spelling, for a
    /// variable no declaration in view resolves.
    fn key_group_spelled(&self, var_text: &str) -> Option<HashKeyOwner> {
        let bare_name = self.names().strip_sigils(var_text);
        self.symbols.every().find_map(|sym| match &sym.detail {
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
        for sym in self.symbols.every() {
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
                                    detail: Some(format!("{}->new(:param)", class_name).into()),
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

        for r in self.refs().every() {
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
    let detail = detail.map(CandidateDetail::from);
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
                    detail: detail.clone().or(Some(format!("@{}", bare_name).into())),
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
                        .or(Some(format!("last index of @{}", bare_name).into())),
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
                    detail: detail.clone().or(Some(format!("%{}", bare_name).into())),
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
                    detail: Some("array slice".into()),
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
                    detail: detail.clone().or(Some("hash slice".into())),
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
                    detail: Some("hash kv slice".into()),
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
                    detail: Some("array kv slice".into()),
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

/// A sub another file declares, as hover writes it under the `name` the
/// asker calls it by. A prototype stands in for parameters nothing states,
/// and beside those it does.
pub fn format_cross_file_signature(name: &str, sub_info: &SubInfo<'_>) -> String {
    let params = sub_info.params();
    let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
    match sub_info.prototype() {
        Some(proto) if names.is_empty() => format!("sub {name}({proto})"),
        Some(proto) => format!("sub {name} :prototype({proto}) ({})", names.join(", ")),
        None => format!("sub {name}({})", names.join(", ")),
    }
}

/// Build a `ResolvedSub::CrossFile` from a SubInfo view, snapshotting owned data.
fn cross_file_resolved(sub_info: &SubInfo<'_>, idx: Option<&dyn CrossFileLookup>) -> ResolvedSub<'static> {
    let params: Vec<ParamInfo> = sub_info.signature_params().into_owned();
    let param_types: Vec<Option<InferredType>> = params
        .iter()
        .map(|p| sub_info.param_type(p, idx))
        .collect();
    ResolvedSub::CrossFile {
        params,
        param_types,
        input_keys: sub_info.input_keys().to_vec(),
    }
}

/// `more`'s candidates that `to` has under no label yet.
pub fn add_unnamed(to: &mut Vec<CompletionCandidate>, more: Vec<CompletionCandidate>) {
    let named: HashSet<String> = to.iter().map(|c| c.label.clone()).collect();
    to.extend(more.into_iter().filter(|c| !named.contains(&c.label)));
}
