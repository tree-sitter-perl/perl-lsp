//! The resolution vocabulary: what a cursor can resolve TO (`TargetRef`,
//! `ResolvedTarget`, `TargetKind`), where a hit lives (`RefLocation`), and
//! the per-feature policy those types carry (rename scope/options, group
//! member rename rules).
use super::*;
use crate::model::file_analysis::ClassSet;
use std::sync::Arc;

/// How a method that participates in an inheritance hierarchy is scoped for
/// references + rename — `initializationOptions.rename.overrideScope`.
///
/// * `Hierarchy` (default) — the standard IDE refactor: the whole override
///   family (base decl + every override + all dispatching call sites), gathered
///   over proven `@ISA`/`use parent`/role edges (never name matches).
/// * `Dispatch` — precise: only the cursor's own definition + the call sites
///   that dispatch to *that* definition (incl. `SUPER::` calls targeting it),
///   leaving sibling overrides untouched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OverrideScope {
    #[default]
    Hierarchy,
    Dispatch,
}

impl std::str::FromStr for OverrideScope {
    type Err = serde::de::value::Error;

    /// The spelling `overrideScope` takes in `initializationOptions`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        serde::Deserialize::deserialize(serde::de::IntoDeserializer::into_deserializer(s))
    }
}

/// `initializationOptions.rename` — the rename sub-object as a serde schema (the
/// struct IS the schema: camelCase keys, absent ones default). Mirrors
/// `symbols::DiagnosticOptions`; a malformed value leaves the defaults in place.
#[derive(Debug, Clone, Copy, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RenameOptions {
    pub override_scope: OverrideScope,
}

/// Identifies what we're collecting references to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TargetRef {
    pub name: String,
    /// The ORIGIN file's name spellings — what its keys are computed with.
    pub names: crate::model::file_analysis::NameSpellings,
    pub kind: TargetKind,
    /// Override-fan-out scope for callable (`Sub`/`Method`) targets — read by
    /// `sites` to pick family-membership (Hierarchy) vs
    /// dispatch-chain (Dispatch) matching. Irrelevant for other kinds.
    pub scope: OverrideScope,
    /// For a `Method` target, the inheritance rename-chain
    /// `[cursor_class, ..., defining_class]` computed ONCE from the
    /// originating analysis (the only file that knows the cursor class's
    /// parents). A `sub NAME` declaration in ANY class on this set is a
    /// declaration of the same callable (`sites::Declared::declares`).
    /// Empty for non-Method kinds (their decl match is the strict scope).
    pub method_classes: ClassSet,
    /// Whether the target's defining symbol is an enum-constant shape — a
    /// name C hoists into the enclosing scope, so BARE unresolved reads
    /// (`case OP_SCOPE:`) are legitimate uses. False for receiver-reached
    /// members (fields/methods) and every Perl target: bare same-named
    /// tokens elsewhere are noise, not references (the `formatter::format`
    /// 1621-hit sweep). Minted from the defining symbol
    /// (`class_content_is_bare_constant`); the matcher may also re-derive it
    /// per scanned file when the index is in hand.
    pub bare_constant: bool,
    /// Which member family this target names, minted from the fact that
    /// produced it: a `FieldAccess` cursor or a stored-member declaration
    /// is `Value`, a `MethodCall` cursor or a sub declaration `Callable`,
    /// and a target no cursor or declaration told about is `None` (both).
    /// The declaring language's `MemberSpaces` decides what each family
    /// matches (`docs/adr/member-kinds.md`).
    pub member_kind: Option<MemberKind>,
    /// Pack-language visibility identity: the canonical paths of the files
    /// that define this target AS THE ORIGIN FILE SEES IT (the origin itself,
    /// candidates in its include closure, and candidates whose closure reaches
    /// back to the origin — the header-decl ↔ TU-def link). The backward match
    /// side (`refs::Gate`) accepts a name match in a scanned file
    /// only when that file can see one of these — the same include-closure
    /// visibility forward resolution (`ScopedLookup`) applies, so gd and gr
    /// stay mirrored on the SAME key: name + visibility. Empty = no gate
    /// (every Perl target: Perl identity is package/sigil, not closure).
    pub def_paths: Arc<Vec<String>>,
    /// For a constructor target, the classes whose constructions may run
    /// it: the class declaring it and its descendants. A construction's
    /// reference is keyed by the class it spells, never by the constructor
    /// (`RefKind::MethodCall::constructs`), so these are where its sites
    /// are retrieved. Empty for every other target.
    pub constructed_classes: ClassSet,
    /// Whose `main` the target is in, for a target of `main`
    /// (`CandidateSet::in_program`). `None` = a package with a name of its
    /// own, one package wherever it is written.
    pub main_of: Option<MainOf>,
}

/// The `main` one file runs in. Every package-less script fills `main`, so
/// a name there is the same name only across files some program runs
/// together.
#[derive(Clone)]
pub struct MainOf {
    pub(super) file: FileKey,
    /// `None` when nothing knows what runs with `file`: it is alone.
    pub(super) program: Option<std::sync::Arc<dyn crate::model::file_analysis::Program>>,
}

impl std::fmt::Debug for MainOf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("MainOf").field(&self.file).finish()
    }
}

/// One file's `main` is one `main`: its program is the file's to say.
impl PartialEq for MainOf {
    fn eq(&self, other: &Self) -> bool {
        file_key_eq(&self.file, &other.file)
    }
}

impl Eq for MainOf {}

impl std::hash::Hash for MainOf {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        key_for_sort(&self.file).hash(state);
    }
}

impl MainOf {
    /// `sites` less the ones in another program's `main`. A name written in
    /// a file two programs share is one name in both, so the sites reached
    /// are every one tied to this file by a run of such files: a rename that
    /// stopped sooner would leave one of the programs calling the old name.
    pub(super) fn narrow(&self, sites: &mut Vec<RefLocation>) {
        let path = |s: &RefLocation| s.key.canonical_path().cloned();
        let tied = match &self.program {
            Some(program) => {
                let holding: std::collections::HashSet<CanonicalPath> = sites.iter().filter_map(path).collect();
                program.tied(&holding.into_iter().collect::<Vec<_>>())
            }
            None => Default::default(),
        };
        sites.retain(|s| file_key_eq(&s.key, &self.file) || path(s).is_some_and(|p| tied.contains(&p)));
    }
}

impl TargetRef {
    /// Build a `Method` target, precomputing the inheritance rename-chain
    /// from `origin` so declaration matching in any scanned file can admit
    /// `sub NAME` in an ancestor class — not just the cursor's static class.
    ///
    /// The chain can only be derived here: a base file (`BaseWorker.pm`)
    /// scanned later doesn't know its child `MyWorker`, so it can't recompute
    /// the chain that links the call's `MyWorker` invocant to the parent decl.
    pub fn method(
        name: String,
        class: String,
        member_kind: Option<MemberKind>,
        origin: &FileAnalysis,
        module_index: Option<&dyn CrossFileLookup>,
        scope: OverrideScope,
    ) -> Self {
        let method_classes =
            method_classes_for(origin, &class, &name, member_kind, module_index, scope);
        // Where a construction is keyed by the class it spells, a
        // constructor's sites sit under its class and every descendant
        // that may inherit it, never under its own name.
        let mut constructed_classes = ClassSet::default();
        if crate::model::conventions::conventions_of(&origin.language).construction == ConstructionKey::Class {
            let constructor = origin
                .constructor_of(&class, module_index)
                .filter(|(_, ctor)| *ctor == name)
                .map(|(defining, _)| defining);
            if let Some(defining) = constructor {
                constructed_classes = origin.owned_accessor_family(&defining, module_index).union(&method_classes);
            }
        }
        TargetRef {
            name,
            names: origin.names().clone(),
            kind: TargetKind::Method { class },
            method_classes,
            scope,
            def_paths: Arc::default(),
            bare_constant: false,
            member_kind,
            constructed_classes,
            main_of: None,
        }
    }

    /// The name keys a reference to this target can sit under
    /// (`Ref::match_key`), spelled with `names`: the target's own name and a
    /// constructor's constructed classes.
    pub fn retrieval_keys(&self, names: &crate::model::file_analysis::NameSpellings) -> Vec<String> {
        let mut keys = Vec::new();
        let mut add = |spelling: &str| {
            let k = crate::model::file_analysis::name_match_key(spelling, names);
            if !keys.contains(&k) {
                keys.push(k);
            }
        };
        add(&self.name);
        self.constructed_classes.iter().for_each(|c| add(c));
        if !self.constructed_classes.is_empty() {
            add(crate::model::conventions::CONSTRUCTED_BY_VALUE);
        }
        keys
    }

    /// This target spelled as every member of its override family spells it:
    /// under Hierarchy the family is what a site is judged by, and a class in
    /// it adds nothing. A sub's own package still does where a file can hold
    /// it unattributed (`sites::Space::Relative`), which takes a closure.
    pub(super) fn as_family(&self) -> TargetRef {
        let mut family = self.clone();
        if self.scope == OverrideScope::Hierarchy {
            if let Some(any) = self.method_classes.iter().next() {
                match &mut family.kind {
                    TargetKind::Method { class } if self.method_classes.contains(class) => *class = any.clone(),
                    TargetKind::Sub { package: Some(p) } if self.def_paths.is_empty() && self.method_classes.contains(p) => *p = any.clone(),
                    _ => {}
                }
            }
        }
        family
    }

    /// Build a `Method` target for a class-OWNED synthesized accessor (a Moo
    /// `has` reader, a DBIC column/relationship accessor). Its override family
    /// is `owned_accessor_family` — the owning class and its descendants only,
    /// NEVER a framework ancestor that happens to define a real `sub` of the
    /// same name (`DBIx::Class::PK::id`). Renaming a synthesized `id` column
    /// must not reach that generic accessor nor every unrelated sibling Result
    /// class under it. Fixed `Hierarchy` scope: an owned accessor is
    /// shared down the hierarchy by construction; the family already encodes
    /// exactly the classes that inherit it.
    pub fn owned_accessor(
        name: String,
        class: String,
        member_kind: MemberKind,
        origin: &FileAnalysis,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Self {
        let method_classes = origin.owned_accessor_family(&class, module_index);
        TargetRef {
            name,
            names: origin.names().clone(),
            kind: TargetKind::Method { class },
            method_classes,
            scope: OverrideScope::Hierarchy,
            def_paths: Arc::default(),
            bare_constant: false,
            member_kind: Some(member_kind),
            constructed_classes: ClassSet::default(),
            main_of: None,
        }
    }

    /// Build a non-Method target (no inheritance fan-out for declarations).
    /// `origin` is the file the cursor sits in: its spellings key the
    /// target's name in every store the walk consults.
    pub fn new(name: String, kind: TargetKind, origin: &FileAnalysis) -> Self {
        Self::spelled(name, kind, origin.names())
    }

    /// `new`, with the spellings of the language the name is in.
    pub fn spelled(name: String, kind: TargetKind, names: &crate::model::file_analysis::NameSpellings) -> Self {
        debug_assert!(
            !matches!(kind, TargetKind::Method { .. }),
            "use TargetRef::method so the rename chain is populated"
        );
        TargetRef {
            name,
            names: names.clone(),
            kind,
            method_classes: ClassSet::default(),
            scope: OverrideScope::default(),
            def_paths: Arc::default(),
            bare_constant: false,
            member_kind: None,
            constructed_classes: ClassSet::default(),
            main_of: None,
        }
    }

    /// Whether this target renames cross-file through `refs_to` (matched by
    /// owner/scope structure across the workspace) vs. the single-file
    /// `rename_at` fallback. Per-feature policy lives on the target (rule #10),
    /// not inline in a handler. The kinds here key on a workspace-stable owner
    /// (a package, a class, a sub, a package global, a sub-owned hash key, a
    /// handler owner), so name + owner pins them in any file; a lexical or an
    /// owner-less hash key can't be matched by name alone elsewhere and stays
    /// single-file. References ignores this — it walks every kind cross-file.
    pub fn supports_cross_file_rename(&self) -> bool {
        matches!(
            self.kind,
            TargetKind::Sub { .. }
                | TargetKind::Method { .. }
                | TargetKind::Package
                | TargetKind::HashKeyOfSub { .. }
                | TargetKind::HashKeyOfInput { .. }
                | TargetKind::HashKeyOfHandler { .. }
                | TargetKind::HashKeyOfHeld(_)
                | TargetKind::Handler { .. }
                | TargetKind::PackageVar { .. }
                | TargetKind::FileScopeValue
                | TargetKind::Constant { .. }
        )
    }

    /// Map a cursor-resolved `RenameKind` to the cross-file target, sharing
    /// the one mapping across both LSP handlers and both CLI modes so
    /// references and rename can't diverge on target identity (rule #5).
    /// `HashKey`/`Variable` aren't simple cross-file callables — they return
    /// `None` and the caller keeps its owner-expansion / lexical handling.
    pub fn from_rename_kind(
        kind: crate::model::file_analysis::RenameKind,
        origin: &FileAnalysis,
        module_index: Option<&dyn CrossFileLookup>,
        scope: OverrideScope,
    ) -> Option<Self> {
        use crate::model::file_analysis::RenameKind;
        Some(match kind {
            RenameKind::Function { name, package } => {
                // A `sub` in a class IS a method (Perl's only sub/method
                // distinction is call shape), so it carries the same override
                // family/chain — a base-`sub` rename reaches overrides + their
                // dispatch sites. A package-less script sub has no class, hence
                // no family, and where functions are filed under a namespace
                // the package of one is no class.
                let class = package.as_ref().filter(|_| !origin.free_name_lookup().files_identities());
                let method_classes = match class {
                    Some(class) => method_classes_for(
                        origin,
                        class,
                        &name,
                        Some(MemberKind::CALLABLE),
                        module_index,
                        scope,
                    ),
                    None => ClassSet::default(),
                };
                // Function targets keep empty def_paths HERE: a Sub cursor
                // is language-neutral (Perl subs mint the same RenameKind)
                // and Perl visibility is package-keyed, never closure-gated.
                // The pack instance of the gate is minted at the set level
                // (`CandidateSet::resolution`), on the caller-declared pack
                // routing fact. Macro-named cursors never reach this arm
                // (the canonical FileScopeValue lanes claim them first,
                // WITH def_paths).
                TargetRef {
                    name,
                    names: origin.names().clone(),
                    kind: TargetKind::Sub { package },
                    method_classes,
                    scope,
                    def_paths: Arc::default(),
                    bare_constant: false,
                    member_kind: Some(MemberKind::CALLABLE),
                    constructed_classes: ClassSet::default(),
                    main_of: None,
                }
            }
            RenameKind::Method { name, class, member } => {
                TargetRef::method(name, class, member, origin, module_index, scope)
            }
            RenameKind::Constant { name, package } => TargetRef::new(name, TargetKind::Constant { package }, origin),
            RenameKind::Package(name) => TargetRef::new(name, TargetKind::Package, origin),
            RenameKind::Handler { owner, name, qualifier } => {
                TargetRef::new(name.clone(), TargetKind::Handler { owner, name, qualifier }, origin)
            }
            RenameKind::HashKey(_) | RenameKind::Variable => return None,
        })
    }
}

/// What the cursor position resolves to, for cross-file queries.
#[derive(Debug, Clone)]
pub enum ResolvedTarget {
    /// A target `refs_to` can walk: callables, packages, handlers, and
    /// hash keys whose owner resolved at build time.
    Target(TargetRef),
    /// A projection group: one source decl spelled several ways (a
    /// Corinna `field $x :param :reader` ↔ its constructor key ↔ its
    /// reader calls). `targets` walk cross-file via `refs_to`;
    /// `local_spans` are the origin-file-only spellings (the field
    /// variable is lexical to the class block). Every span — local and
    /// walked — covers a bare name token, so rename writes one
    /// replacement text everywhere and references list them uniformly.
    Group {
        local_spans: Vec<Span>,
        /// Spellings pinned to a specific file — the class file's
        /// variable/decl spans when the group was minted remotely (the
        /// cursor sat in a consumer; the source decl lives with the
        /// class).
        pinned_spans: Vec<(CanonicalPath, Span)>,
        /// Where the group is DECLARED — a subset of the spellings above,
        /// each carrying its file (`None` = the origin, matching
        /// `local_spans`). The declaration axis of the identity, so
        /// goto-def projects the same group references walks instead of
        /// re-deriving where an inherited attr was declared.
        decl_spans: Vec<(Option<CanonicalPath>, Span)>,
        members: Vec<GroupMember>,
    },
    /// Inherently file-local: lexical variables, and hash keys with no
    /// resolvable owner. Callers keep their single-file path.
    Local,
}

/// One walkable member of a projection group, carrying its own rename
/// rule: bare spellings take the plain new name; name-mapped accessors
/// (`has_size`) re-derive theirs; members whose names don't embed the
/// attr join references but skip rename (honest).
#[derive(Debug, Clone)]
pub struct GroupMember {
    pub target: TargetRef,
    pub rename: MemberRename,
}

#[derive(Debug, Clone)]
pub enum MemberRename {
    Bare,
    Affixed { prefix: String, suffix: String },
    Skip,
}

impl MemberRename {
    pub(super) fn text_for(&self, bare_new: &str) -> Option<String> {
        match self {
            MemberRename::Bare => Some(bare_new.to_string()),
            MemberRename::Affixed { prefix, suffix } => {
                Some(format!("{}{}{}", prefix, bare_new, suffix))
            }
            MemberRename::Skip => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TargetKind {
    /// An `our` (package-global) variable. `package` is the declaring
    /// package; `target.name` is the sigil-bearing name (`$debug`). Unlike a
    /// lexical `my` (which stays `Local`/single-file), a package global is
    /// reachable everywhere as `$Pkg::var`, so rename fans out cross-file:
    /// matches the `our` decl, every qualified `$Pkg::var` access in any file,
    /// and the declaring file's unqualified reads that resolve to it.
    PackageVar { package: String },
    /// A sub defined in a specific package. `None` = the sub has
    /// no package context (top-level script). Matches `Sub`/`Method`
    /// symbols whose `package` field equals this, and `FunctionCall`
    /// refs whose `resolved_package` equals this. Package-scoping
    /// mirrors method's class-scoping — name-only matching
    /// cross-links `Foo::run` and `Bar::run`.
    Sub { package: Option<String> },
    /// A method on a specific class. Matches `Sub`/`Method` symbols
    /// whose `package == class`, and `MethodCall` refs whose invocant
    /// resolves to `class`.
    Method { class: String },
    /// A package/class/module name — matches PackageRef refs.
    Package,
    /// A hash key owned by a specific sub's return value. `package` is the
    /// sub's defining package (or None for top-level / unpackaged subs);
    /// matches `HashKeyOwner::Sub { package, name }` by structural equality.
    HashKeyOfSub { package: Option<String>, name: String },
    /// A key a callable takes as input (`f(key => …)`, a `has` constructor
    /// key). Matches `HashKeyOwner::Input` the way `HashKeyOfSub` matches
    /// `Sub`.
    HashKeyOfInput { package: Option<String>, name: String, slot: InputSlot },
    /// A key a string-dispatched handler takes (`$minion->enqueue(mail =>
    /// [timeout => 1])` reaches `add_task(mail => sub ($job, %o) {…})`).
    /// Matches `HashKeyOwner::Handler` by equality.
    HashKeyOfHandler { owner: HandlerOwner, name: String, slot: InputSlot },
    /// A hash key owned by a class (Moo `has` slots, DBIC columns on a Result class).
    HashKeyOfBridged(String),
    /// A key of the hash held under a key of an owner another file can
    /// reach (`return { db => { host => 1 } }`'s `host`). Carries the whole
    /// `HashKeyOwner::Held`, matched by `found_by`.
    HashKeyOfHeld(crate::model::file_analysis::HashKeyOwner),
    /// An attr's internal hash slot (`$self->{attr}` — or any
    /// `$obj->{attr}` poke; Perl culture is promiscuous about reaching
    /// into the hashref). STRICT `HashKeyOwner::Class` matching, never
    /// `found_by` — broadening would leak other subs' same-named arg
    /// keys into the projection group this member serves.
    InternalHashKey { class: String },
    /// A `Handler` symbol registered on a class (Mojo events, Dancer
    /// routes, etc.). Both the definition (`Handler` symbol) and call
    /// sites (`DispatchCall` refs) match; stacked registrations all
    /// surface separately so features can enumerate every handler.
    Handler {
        owner: HandlerOwner,
        name: String,
        /// The qualifier the handler reads at query time
        /// (`HandlerKey::qualifier`).
        qualifier: Option<String>,
    },
    /// A pack-language file-scope value reachable by BARE NAME from any file
    /// that can see it (C's flat linkage): an object- or function-like
    /// `#define`, a global variable, an anonymous-enum constant. The backward
    /// (def→uses) mirror of the by-name forward resolutions — the macro
    /// goto-def lane and the generic cross-file name tail — so both
    /// directions share one key: the bare name. Matches every `#define` of
    /// the name (config variants included, never pruned), file-scope
    /// `Variable` decls, and name-keyed bare reads / unresolved calls /
    /// type-position uses. Never minted from a Perl cursor (Perl variables
    /// carry sigils; Perl callables aren't `Variable` symbols).
    FileScopeValue,
    /// A free constant filed under its namespace (`None`: the global one;
    /// php's `const X`, `define('X', …)`). Matches the constant declared
    /// there and every constant reference resolving to it
    /// (`FileAnalysis::free_name_declared`) — never a same-leaf constant
    /// of another namespace, nor a function or variable of its name.
    Constant { package: Option<String> },
}

impl TargetKind {
    /// The package or class the target belongs to: the one whose file set is
    /// where it can be written.
    pub fn package(&self) -> Option<&str> {
        use crate::model::file_analysis::HashKeyOwner;
        fn handler(owner: &HandlerOwner) -> Option<&str> {
            match owner {
                HandlerOwner::Class(c) => Some(c),
                HandlerOwner::Rail(_) | HandlerOwner::Receiver(_) => None,
            }
        }
        match self {
            TargetKind::PackageVar { package } => Some(package),
            TargetKind::Sub { package }
            | TargetKind::HashKeyOfSub { package, .. }
            | TargetKind::HashKeyOfInput { package, .. }
            | TargetKind::Constant { package } => package.as_deref(),
            TargetKind::Method { class } | TargetKind::InternalHashKey { class } | TargetKind::HashKeyOfBridged(class) => {
                Some(class)
            }
            TargetKind::HashKeyOfHandler { owner, .. } | TargetKind::Handler { owner, .. } => handler(owner),
            TargetKind::HashKeyOfHeld(owner) => match owner.root() {
                HashKeyOwner::Class(class) | HashKeyOwner::Bridged { class } => Some(class),
                HashKeyOwner::Sub { package, .. } => package.as_deref(),
                HashKeyOwner::Input { package, .. } => package.as_deref(),
                HashKeyOwner::Handler { owner, .. } => handler(owner),
                HashKeyOwner::Variable { .. } | HashKeyOwner::AnonInput { .. } | HashKeyOwner::Held { .. } => None,
            },
            TargetKind::Package | TargetKind::FileScopeValue => None,
        }
    }
}

/// A located reference in some file.
#[derive(Debug, Clone)]
pub struct RefLocation {
    pub key: FileKey,
    pub span: Span,
    /// Read/Write/Declaration — the access classification the matcher minted
    /// at the site. `highlights()` renders it as the LSP highlight kind;
    /// other projections carry it for symmetry (a reference IS its access).
    pub access: AccessKind,
    /// What rename does at this site — the one rename-site policy every
    /// rename-shaped projection reads.
    pub rewrite: SiteRewrite,
    /// A per-candidate fact worth surfacing beside the location — a macro
    /// variant's reachability verdict, a delegation see-through note. LSP
    /// `Location` has no label slot so the editor adapter drops it (ordering
    /// conveys rank); the CLI renders it and the gold harness asserts on it.
    pub label: Option<String>,
}

/// What rename does at one site of the references image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SiteRewrite {
    /// The site spells the name literally; rename rewrites it.
    Yes,
    /// A real use with no literal token of its own — a const-folded name
    /// (`my $e = 'ready'; $obj->on($e)`) whose span IS the variable. Rename
    /// leaves it; the rewrite lands on the literal the fold came from.
    Skip,
    /// A use spelled through a delegating macro (`IncRef(x)` for
    /// `#define IncRef(sv) Perl_Inc(sv)`): the token spells the macro, whose
    /// body is not a collected span, so renaming the target would leave the
    /// chain pointing at the old name.
    ThroughMacro,
    /// A construction (`new Foo`, python's `Foo()`) of a constructor
    /// target: its token spells the class, so renaming the constructor
    /// would leave it calling the old name.
    Construction,
    /// The declaration of a name its language gives (python's generated
    /// `__init__`, a php enum's `value`): its token spells something else,
    /// and every use would lose what it names.
    NamedByLanguage,
    /// A union receiver's member access (`$pet->sound`, `$pet` a Cat or a
    /// Bird): renaming one class's member here breaks the call for the
    /// classes listed, which the rename would not touch.
    Shared { also_on: Vec<String> },
    /// A key site whose value also came from hashes the target is not
    /// (`pick()->{job}`, `pick` returning `build()` or `other()`): the
    /// rename splits one runtime hash if a source has a site of the key
    /// the rename misses. Settled against the image before it refuses
    /// (`refs::release_reached_sources`).
    KeyShared { sources: Vec<KeySource> },
}

/// A source of a key site's value: its owner, and for an owner only its
/// own file can read (a lexical's group), that file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySource {
    pub owner: crate::model::file_analysis::HashKeyOwner,
    pub home: Option<CanonicalPath>,
    /// A site of the key in this source the rename would not rewrite —
    /// where to rename from — once the image is settled.
    pub left: Option<(PathBuf, Span)>,
}

impl SiteRewrite {
    /// `Skip` unless `literal` — the site's name token is its own.
    pub fn literal_if(literal: bool) -> Self {
        if literal { SiteRewrite::Yes } else { SiteRewrite::Skip }
    }

    pub fn rewrites(&self) -> bool {
        matches!(self, SiteRewrite::Yes)
    }

    /// The classes a `Shared` site also dispatches to; empty otherwise.
    pub fn also_on(&self) -> &[String] {
        match self {
            SiteRewrite::Shared { also_on } => also_on,
            _ => &[],
        }
    }
}

impl RefLocation {
    /// A literal site (`SiteRewrite::Yes`, no label).
    pub fn at(key: FileKey, span: Span, access: AccessKind) -> Self {
        RefLocation { key, span, access, rewrite: SiteRewrite::Yes, label: None }
    }

    pub fn with_rewrite(mut self, rewrite: SiteRewrite) -> Self {
        self.rewrite = rewrite;
        self
    }

    pub fn with_label(mut self, label: Option<String>) -> Self {
        self.label = label;
        self
    }

    pub fn to_url(&self) -> Option<Url> {
        match &self.key {
            FileKey::Url(u, _) => Some(u.clone()),
            FileKey::Path(p) => Url::from_file_path(p).ok(),
        }
    }
}
