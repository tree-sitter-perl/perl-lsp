//! Cross-file capability: `CachedModule`, `SubInfo`, the `CrossFileLookup`
//! trait and `ScopedLookup`, plus the global path-intern table.

use super::*;

// ---- Cross-file lookup capability ----

/// The tier a file the index holds belongs to. A fact on the file's record,
/// minted where the file lands: a front door registers the project's own
/// files, the dependency tier lands the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileRole {
    Workspace,
    /// Read-only: visible to references, never rewritten by rename, never
    /// swept for the project's diagnostics.
    Dependency,
}

/// A module in the cache — its filesystem path plus the full FileAnalysis of
/// its source. Shared by reference-count so async handlers don't deep-copy.
#[derive(Debug)]
pub struct CachedModule {
    pub path: crate::util::canonical_path::CanonicalPath,
    pub analysis: std::sync::Arc<FileAnalysis>,
}

impl CachedModule {
    /// Whether this is the file `fa` was made from, whichever copy of it `fa`
    /// is. One file has several analyses at once (as built, with its imports
    /// typed, as last saved and as edited), each with a bag of its own, so
    /// what tells files apart is the path. An analysis nobody named a file
    /// for is told by its bag.
    pub fn is_file_of(&self, origin: Option<&std::path::Path>, bag: crate::model::witnesses::BagId) -> bool {
        match origin {
            Some(file) => file == &*self.path,
            None => self.analysis.witnesses.id() == bag,
        }
    }

    pub fn new(path: crate::util::canonical_path::CanonicalPath, analysis: std::sync::Arc<FileAnalysis>) -> Self {
        CachedModule { path, analysis }
    }

    /// Whether a load of `name`, which this file declares, finds this file
    /// (`FileIdentity::loads_from`): it is a copy of the module, which hides
    /// another copy, and not a file that only adds to the package.
    pub fn loads_as(&self, name: &str) -> bool {
        crate::model::conventions::conventions_of(&self.analysis.language)
            .file_identity
            .loads_from(self.path.as_path(), name)
    }

    /// The module whose load brings `name`, which this file declares: `name`
    /// itself where the file is found by it, else the package the file is
    /// found by (`Shop` for the `Shop::Line` that `Shop.pm` also declares).
    /// `None` for a file no load finds by a name it declares (a script).
    pub fn loader_of<'a>(&'a self, name: &'a str) -> Option<&'a str> {
        if self.loads_as(name) {
            return Some(name);
        }
        self.analysis
            .namespace_ranges
            .iter()
            .map(|r| r.namespace.as_str())
            .filter(|n| self.loads_as(n))
            .max_by_key(|n| n.len())
    }

    /// The search root that load would have to start from
    /// (`FileIdentity::load_root`).
    pub fn load_root(&self, name: &str) -> Option<&std::path::Path> {
        crate::model::conventions::conventions_of(&self.analysis.language)
            .file_identity
            .load_root(self.path.as_path(), name)
    }

    // Symbol/bag readers deliberately do NOT live on CachedModule: an index
    // copy may be evicted on any axis, so consumers mint the sibling on a
    // present view (`at.sub_info(&idx.whole_present(&at.module))` etc.) —
    // a convenience wrapper here would compile everywhere and silently
    // answer empty at scale.
}

/// A folder a `use lib` line names.
pub enum LibFolder<'a> {
    At(std::path::PathBuf),
    /// Computed (`"$Bin/../../Kernel/cpan-lib"`): any folder of the project it
    /// may spell. A reader asks it about a folder in hand
    /// (`PathShape::names_folder`): thousands may fit one line, so nobody
    /// lists them for a file that asks.
    Spelled(&'a StringPattern),
}

/// A view into a module's metadata for a named sub/method.
impl FileAnalysis {
    /// The folders this file's `use lib` lines may name, first to last, as
    /// joined and not looked up. A relative one starts from the working
    /// directory in Perl: for a server that is the project's root, then the
    /// file's own directory, where a script run from its place would see it.
    pub fn lib_folders<'a>(
        &'a self,
        workspace: Option<&'a std::path::Path>,
        file_dir: Option<&'a std::path::Path>,
    ) -> impl Iterator<Item = LibFolder<'a>> + 'a {
        self.lib_roots.iter().flat_map(move |spelled| {
            let whole = spelled.complete().map(std::path::Path::new);
            let absolute = whole.filter(|lib| lib.is_absolute()).map(|lib| lib.to_path_buf());
            let relative = whole.filter(|lib| lib.is_relative()).into_iter().flat_map(move |lib| {
                workspace.into_iter().chain(file_dir).map(move |base| base.join(lib))
            });
            let part = whole.is_none().then_some(LibFolder::Spelled(spelled));
            absolute.into_iter().chain(relative).map(LibFolder::At).chain(part)
        })
    }

    /// The `SubInfo` view of `primary`, a callable of THIS analysis. Mint it
    /// from a bag-present copy when the bag-backed accessors will be read; an
    /// evicted index copy answers those with `None`. A callable another file
    /// declares is a `Declared`, which mints its own (`Declared::sub_info`).
    pub fn sub_info<'a>(&'a self, primary: &'a Symbol) -> SubInfo<'a> {
        let primary = self.body_of(primary);
        let input_keys: Vec<String> = self
            .hash_key_defs_for_owner(&HashKeyOwner::input_of(primary, &self.namespace_ranges))
            .iter()
            .map(|s| s.name.clone())
            .collect();

        SubInfo { analysis: self, primary, input_keys }
    }

    /// Locate a package-global variable declaration (`our $x` / `our @arr`
    /// / `our %h`) by its sigil-bearing name within `package`. Powers
    /// cross-file goto-def for a fully-qualified read (`$Foo::Bar::x`).
    /// `name` includes the sigil (`$x`, `@arr`, `%h`) to match how variable
    /// symbols are keyed.
    pub fn package_var_def_line(&self, name: &str, package: &str) -> Option<u32> {
        self.symbols
            .named_in(name, Some(package))
            .find(|s| {
                matches!(s.kind, SymKind::Variable | SymKind::Field)
            })
            .map(|s| s.span.start.row as u32)
    }

    /// True if a sub/method with this name is defined in this module
    /// *attributed to `package`* — not merely declared somewhere in the
    /// file. Cross-package typeglob installs
    /// (`*{'DateTime::'.$sub} = …` inside `package DateTime::PP`)
    /// synthesize a symbol whose `package` (DateTime) differs from the
    /// file's own module name (DateTime::PP), so a class-keyed method
    /// lookup must ask by package, not by module-name match.
    pub fn has_sub_in_package(&self, name: &str, package: &str) -> bool {
        self.symbols.callables_in(name, Some(package)).any(|s| !s.flags.contains(SymbolFlags::BODILESS))
    }

    /// Every package this file attributes a sub/method to — exactly the
    /// key `has_sub_in_package` tests against. Normally the file's own
    /// declared packages; a cross-package typeglob install
    /// (`*{'DateTime::x'} = …` inside `package DateTime::PP`) also
    /// attributes the synthesized sub to the TARGET package, which no
    /// `package` statement in this file names. The cross-file provider
    /// index is fed from this, so "which module declares `m` for class
    /// `C`" is a bucket read keyed by C instead of a scan over every
    /// module declaring a sub named `m`.
    pub fn provided_packages(&self) -> Vec<String> {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut out = Vec::new();
        for s in self.symbols().every() {
            if !matches!(s.kind, SymKind::Sub | SymKind::Method) {
                continue;
            }
            if let Some(pkg) = s.package.as_deref() {
                if seen.insert(pkg) {
                    out.push(pkg.to_string());
                }
            }
        }
        out
    }

    /// Completion candidates for `use Module qw(|)`: what this file says
    /// `module` exports, another module's names it passes on among them
    /// (`export_surface_with_index`), `@EXPORT` first (sort tier 10) then
    /// `@EXPORT_OK` (tier 20), deduped. Detail carries the resolved return
    /// type when known. The adapter projects these; the "still indexing" affordance for
    /// a not-yet-cached module is the adapter's (there's no entity to gather).
    pub fn import_list_candidates(&self, module: &str, index: &dyn CrossFileLookup) -> Vec<CompletionCandidate> {
        let mut seen = HashSet::new();
        let surface = self.export_surface_with_index(module, index);
        let lists = [(surface.default_set(), "@EXPORT", 10), (surface.optional_set(), "", 20)];
        lists
            .into_iter()
            .flat_map(|(names, list, sort_priority)| names.iter().map(move |name| (name, list, sort_priority)))
            .filter(|(name, ..)| seen.insert(name.as_str()))
            .map(|(name, list, sort_priority)| {
                let returns = declaration_of(index, module, name).and_then(|at| {
                    let theirs = index.whole_present(&at.module);
                    let returns = at.sub_info(&theirs)?.return_type(None)?;
                    Some(format!("→ {}", self.render_type(&returns)))
                });
                let said: Vec<&str> = [list, returns.as_deref().unwrap_or("")].into_iter().filter(|part| !part.is_empty()).collect();
                CompletionCandidate {
                    label: name.clone(),
                    kind: SymKind::Sub,
                    is_static: false,
                    detail: (!said.is_empty()).then(|| said.join(" ").into()),
                    insert_text: None,
                    sort_priority,
                    additional_edits: vec![],
                    import_fact: None,
                    display_override: None,
                    member_rank: None,
                }
            })
            .collect()
    }
}

pub struct SubInfo<'a> {
    analysis: &'a FileAnalysis,
    primary: &'a Symbol,
    input_keys: Vec<String>,
}

impl<'a> SubInfo<'a> {
    pub fn def_line(&self) -> u32 {
        self.primary.span.start.row as u32
    }

    /// The parameters as the callable's own file reads them
    /// (`FileAnalysis::params_of`).
    pub fn params(&self) -> std::borrow::Cow<'a, [ParamInfo]> {
        self.analysis.params_of(self.primary)
    }

    /// The prototype it states (`Symbol::prototype`).
    pub fn prototype(&self) -> Option<&'a str> {
        self.primary.prototype()
    }

    /// The parameters signature help shows
    /// (`FileAnalysis::signature_params_of`).
    pub fn signature_params(&self) -> std::borrow::Cow<'a, [ParamInfo]> {
        self.analysis.signature_params_of(self.primary)
    }

    /// Pass `module_index` so a return type produced by a cross-file method
    /// chain in the sub body resolves; `None` keeps it single-file.
    /// The view wraps only callables, whatever detail their builder gave
    /// them (a pack's callable carries none).
    pub fn return_type(&self, module_index: Option<&dyn CrossFileLookup>) -> Option<InferredType> {
        self.analysis.symbol_return_type_via_bag_ctx(self.primary.id, None, module_index)
    }

    /// The callable's own symbol in its defining analysis.
    pub fn symbol(&self) -> &'a Symbol {
        self.primary
    }

    pub fn doc(&self) -> Option<&'a str> {
        match &self.primary.detail {
            SymbolDetail::Sub { doc, .. } => doc.as_deref(),
            _ => None,
        }
    }

    /// The names the callable takes as named arguments.
    pub fn input_keys(&self) -> &[String] {
        &self.input_keys
    }

    /// The type one of this sub's parameters takes.
    pub fn param_type(&self, param: &ParamInfo, idx: Option<&dyn CrossFileLookup>) -> Option<InferredType> {
        self.analysis.param_type_by(param, self.primary.span.end, idx)
    }
}

/// What query-time cross-file resolution needs from the dependency
/// index. `ModuleIndex` implements this; `file_analysis`/`witnesses`
/// depend on the capability, not the index — the inversion that breaks
/// the FA ↔ index cycle (dependency inversion; the index implements it).
///
/// Object-safe by design: a `&dyn CrossFileLookup` rides
/// `witnesses::BagContext`, hence the `&mut dyn FnMut` callback params.
/// Process-global path interner (`docs/adr/relational-ref-index.md`,
/// residency phases): closure paths repeat across nearly every file in a
/// tree (abseil shares ~90% of its header universe per TU), so resident
/// copies share ONE allocation per unique path instead of one per
/// (file × path). Serialized form stays a plain string sequence — blob
/// layout unchanged, interning happens on the way in.
pub mod path_intern {
    use std::sync::{Arc, OnceLock};

    // ---- Global path-id table (the ClosureList substrate) ----
    //
    // Closures at scale are the largest resident bucket as 16-byte
    // `Arc<str>` pointer vecs (chromium: 2.8 GB / 41% of the floor). A
    // sorted `Arc<[u32]>` over one process-global id table is 4× smaller
    // per entry and turns the hot membership gate into id-compare binary
    // search. IDs are process-local (never serialized — the blob keeps
    // `Vec<String>`), so the table only ever grows within a session.

    use std::collections::HashMap;
    use std::sync::RwLock;

    struct PathIds {
        by_str: HashMap<Arc<str>, u32>,
        by_id: Vec<Arc<str>>,
    }

    static IDS: OnceLock<RwLock<PathIds>> = OnceLock::new();

    fn ids() -> &'static RwLock<PathIds> {
        IDS.get_or_init(|| {
            RwLock::new(PathIds { by_str: HashMap::new(), by_id: Vec::new() })
        })
    }

    /// The id for `s`, minting one if unseen.
    fn id_intern(s: &str) -> u32 {
        {
            let g = ids().read().unwrap();
            if let Some(&id) = g.by_str.get(s) {
                return id;
            }
        }
        let mut g = ids().write().unwrap();
        if let Some(&id) = g.by_str.get(s) {
            return id;
        }
        let a: Arc<str> = Arc::from(s);
        let id = g.by_id.len() as u32;
        g.by_id.push(a.clone());
        g.by_str.insert(a, id);
        id
    }

    /// The id for `s` ONLY if some closure already interned it — a miss
    /// means no closure can contain it (lookups must not grow the table).
    fn id_lookup(s: &str) -> Option<u32> {
        ids().read().unwrap().by_str.get(s).copied()
    }

    fn str_of(id: u32) -> Arc<str> {
        ids().read().unwrap().by_id[id as usize].clone()
    }

    /// Process-wide table cost (counted ONCE, not per file): unique paths
    /// and their string bytes across both the Arc pool and the id table.
    pub fn table_stats() -> (usize, usize) {
        let g = ids().read().unwrap();
        let bytes: usize = g
            .by_id
            .iter()
            .map(|a| a.len() + std::mem::size_of::<Arc<str>>() * 2 + 8)
            .sum();
        (g.by_id.len(), bytes)
    }

    /// The id for `s` if any closure has interned it — `None` means no
    /// closure anywhere contains it. The one-per-query half of the
    /// `contains_id` fast path.
    pub fn lookup_id(s: &str) -> Option<u32> {
        id_lookup(s)
    }

    /// A file's `#include` closure as sorted path-ids over the global
    /// table. Semantically a set of path strings; consumers ask membership
    /// (`contains`) or iterate the strings — the representation is private
    /// so it can keep shrinking (`docs/forks-resolved.md`, closure
    /// representation fork).
    #[derive(Debug, Clone, Default)]
    pub struct ClosureList(Arc<[u32]>);

    impl ClosureList {
        pub fn from_iter<'a>(items: impl Iterator<Item = &'a str>) -> Self {
            let mut v: Vec<u32> = items.map(id_intern).collect();
            v.sort_unstable();
            v.dedup();
            ClosureList(v.into())
        }

        pub fn contains(&self, s: &str) -> bool {
            match id_lookup(s) {
                Some(id) => self.0.binary_search(&id).is_ok(),
                None => false,
            }
        }

        /// Membership by pre-resolved id — hot loops (the backward walk's
        /// visibility gate runs once per candidate file) resolve the query
        /// string to an id ONCE via `lookup_id` and test lock-free here.
        pub fn contains_id(&self, id: u32) -> bool {
            self.0.binary_search(&id).is_ok()
        }

        pub fn is_empty(&self) -> bool {
            self.0.is_empty()
        }

        /// The member paths as shared strings (save path, visibility sets).
        pub fn iter_strs(&self) -> impl Iterator<Item = Arc<str>> + '_ {
            self.0.iter().map(|&id| str_of(id))
        }

        /// Per-file resident bytes (the id array; the global table is
        /// counted once process-wide, not per file).
        pub fn heap_bytes(&self) -> usize {
            self.0.len() * std::mem::size_of::<u32>()
        }
    }

    impl serde::Serialize for ClosureList {
        fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            s.collect_seq(self.iter_strs().map(|a| a.as_ref().to_owned()))
        }
    }

    impl<'de> serde::Deserialize<'de> for ClosureList {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            let raw = <Vec<String> as serde::Deserialize>::deserialize(d)?;
            Ok(ClosureList::from_iter(raw.iter().map(|s| s.as_str())))
        }
    }
}

/// What the index can say of how a class's own member of a name ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberEnds {
    /// Nothing indexed provides the class.
    Unknown,
    /// The class is indexed and none of its files declares the name.
    Absent,
    /// Some file of the class may declare it; joined over them.
    Declared(crate::model::witnesses::Ends),
}

/// The indexed files that may declare a symbol named `name`, of any kind:
/// the files fed under the name plus the row store's. A file that declares no
/// package (a script calling `$obj->on(...)`) is fed under no module name,
/// and a pack's member under none either; only their rows find them.
fn files_that_may_declare(idx: &dyn CrossFileLookup, name: &str) -> Vec<std::sync::Arc<CachedModule>> {
    let mut files: Vec<std::sync::Arc<CachedModule>> = idx
        .modules_with_symbol(name)
        .iter()
        .flat_map(|module| idx.visible_def_candidates(module, Acquire::Land))
        .collect();
    files.extend(idx.ref_candidate_paths(&[name.to_string()]).iter().filter_map(|path| idx.cached_by_path(path)));
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files.dedup_by(|a, b| a.path == b.path);
    files
}

/// Whether any class in an indexed file has a method `name` of its own.
pub fn some_class_declares(idx: &dyn CrossFileLookup, name: &str) -> bool {
    let is_method = |s: &super::Symbol| s.kind == super::SymKind::Method;
    files_that_may_declare(idx, name).iter().any(|file| idx.symbols_present(file).symbols().named(name).any(is_method))
}

/// Every `Handler` symbol a dispatch naming `key` reaches in an indexed
/// file, with the file holding it — THE registration gather hover and
/// dispatch goto-def share.
pub fn handler_registrations(idx: &dyn CrossFileLookup, key: super::HandlerKey<'_>) -> Vec<(std::sync::Arc<CachedModule>, super::Symbol)> {
    let name = key.name;
    let mut out = Vec::new();
    for cached in files_that_may_declare(idx, name) {
        let held = idx.symbols_present(&cached);
        for sym in held.symbols().named(name) {
            if super::handler_answers_in(idx, &cached, &held, sym, key) {
                out.push((cached.clone(), sym.clone()));
            }
        }
    }
    out
}

/// What a lookup does about a name the index does not hold. Every caller
/// states it, because the two readers want opposite things: a read that
/// needs the module's content to answer (`Land`) asks the resolver, and
/// waits for the landing where the reader waits (a one-shot run, a server's
/// diagnostics); bookkeeping that only describes the index as it stands
/// (`Held`: a cache key, a probe that takes any name) must land nothing, or
/// describing the index grows it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Acquire {
    Held,
    Land,
}

/// A name's candidates as `(alternatives, additions)`: the files that may
/// stand in for each other, and the project files that only add to an
/// installed module. A project file hides an installed one only where a load
/// of the name finds it (`CachedModule::loads_as`); any other that declares
/// the package only opens it, so it goes behind the module's own files.
pub type SplitCandidates = (Vec<std::sync::Arc<CachedModule>>, Vec<std::sync::Arc<CachedModule>>);

/// The files declaring one package, by what an asker knows of which one it
/// runs.
#[derive(Default)]
pub struct Declarers {
    /// Copies of the module itself, best first: a load finds one of them, so
    /// the first that answers is the answer.
    pub copies: Vec<std::sync::Arc<CachedModule>>,
    /// The files that only open the package (`package Bar;` in a script), in
    /// groups, nearest first: those that run with the asker, then the others.
    /// Nothing says which file of a group the asker runs, so a group answers
    /// with everything its files say.
    pub openers: Vec<Vec<std::sync::Arc<CachedModule>>>,
}

impl Declarers {
    /// The files that fill `package`, the `main` of `file`'s program: the
    /// file itself, then those that run with it and declare `callable` there.
    pub fn in_program_of(idx: &dyn CrossFileLookup, file: &std::sync::Arc<CachedModule>, package: &str, callable: Option<&str>) -> Declarers {
        let mut others = callable.map(|name| idx.declaring_files(package, name)).unwrap_or_default();
        others.retain(|f| f.path != file.path);
        if !others.is_empty() {
            let program = idx.program_of(&file.analysis, &file.path);
            others.retain(|f| program.as_ref().is_some_and(|p| p.runs(&f.path)));
        }
        Declarers { copies: vec![file.clone()], openers: vec![others] }
    }

    /// Whether a file of `file`'s program declares the sub `name` in
    /// `package`, its `main`.
    pub fn program_declares(idx: &dyn CrossFileLookup, file: &std::sync::Arc<CachedModule>, package: &str, name: &str) -> bool {
        Self::in_program_of(idx, file, package, Some(name)).each().any(|(_, f)| idx.symbols_present(f).has_sub_in_package(name, package))
    }

    /// Every file, in the order to ask.
    pub fn into_files(self) -> Vec<std::sync::Arc<CachedModule>> {
        self.copies.into_iter().chain(self.openers.into_iter().flatten()).collect()
    }

    /// Every file in the order to ask, with the opener group it is in.
    pub fn each(&self) -> impl Iterator<Item = (Option<usize>, &std::sync::Arc<CachedModule>)> {
        let openers = self.openers.iter().enumerate().flat_map(|(g, files)| files.iter().map(move |f| (Some(g), f)));
        self.copies.iter().map(|f| (None, f)).chain(openers)
    }

    /// Whether an answer can turn on which programs the asker runs in: some
    /// file only opens the package.
    pub fn turn_on_programs(&self) -> bool {
        self.openers.iter().any(|group| !group.is_empty())
    }
}

/// The file that wrote a value (`CrossFileLookup::file_of_source`).
pub enum Wrote<'a> {
    /// One the question is being read through: the asker, or a file the
    /// chase went through. An open document is only ever this, since the
    /// index holds its saved text.
    OnTheWay(&'a FileAnalysis),
    /// One the index holds, its bag maybe not in memory.
    Held(std::sync::Arc<CachedModule>),
}

/// What the index answers a cross-file read. No method has a default: an
/// implementor spells each one or names it in `lookup_defaults!`, and a
/// "default" in the docs below is that macro's answer.
pub trait CrossFileLookup {
    /// Which index this is, for scopes and sessions keyed by the index they
    /// were opened on. A handle over an index (`witnesses::IndexReads`)
    /// answers its index's identity, so reading through it keeps those keys.
    fn identity(&self) -> usize;

    /// This lookup, where several threads may ask it at once; `None` for one
    /// that notes what a single read asks it.
    fn from_any_thread(&self) -> Option<&(dyn CrossFileLookup + Sync)>;

    /// Which index answers for `class`'s parents and children: two lookups
    /// that agree here answer alike for it, so what a sweep worked out for
    /// one is the other's (`SweepFamilies`). An index is its own.
    fn ancestry_identity(&self, class: &str) -> usize;

    /// Monotone validity counter for everything a cross-file walk reads —
    /// registrations, freshness records, cache-slot/loader-shape swaps.
    /// The resolution session memoizes consult ANSWERS against it: any
    /// index mutation moves the counter and the memo drops wholesale.
    /// Default `0` (an index that never mutates, or one whose consumers
    /// don't memoize) — a constant is sound because the memo only ever
    /// widens invalidation, never narrows it, and an immutable index has
    /// nothing to invalidate.
    fn resolution_epoch(&self) -> u64;





    /// The row `path`'s file keeps for `key` (`solver::stored`), while the
    /// file is the one it was solved from: a row of any other state of the
    /// file reads absent. Absent means solve the key, never "no answer".
    fn stored_row(
        &self,
        path: &std::path::Path,
        stamp: u64,
        key: &crate::model::witnesses::solver::stored::StoredKey,
    ) -> Option<std::sync::Arc<crate::model::witnesses::solver::stored::StoredRow>>;
    /// Whether this ask is the one to solve `key` for `path`'s file: true
    /// once per key while it is being solved, so other asks read the file
    /// meanwhile instead of solving it again.
    fn reserve_stored_row(&self, path: &std::path::Path, stamp: u64, key: &crate::model::witnesses::solver::stored::StoredKey) -> bool;
    /// Keep the row a reserved ask solved, stamped with the file it came from.
    fn record_stored_row(
        &self,
        path: &std::path::Path,
        stamp: u64,
        key: &crate::model::witnesses::solver::stored::StoredKey,
        row: crate::model::witnesses::solver::stored::StoredRow,
    );
    /// How a call to a callable named `name` defined in another indexed
    /// file ends, from what each declaring file alone says: `None` when
    /// none is known not to come back or to write its arguments (the top).
    fn callable_ends(&self, _name: &str) -> Option<crate::model::witnesses::Ends>;
    /// Whether some callable named `name` that another indexed file
    /// declares is known never to come back. Not `callable_ends`'s
    /// `is_some`: a callable that comes back and writes its arguments has
    /// a row too.
    fn callable_never_completes(&self, _name: &str) -> bool;
    /// Whether any indexed file declares a callable named `name`, in
    /// whichever package.
    fn callable_declared(&self, _name: &str) -> bool;
    /// How a call to the `name` that `class` itself defines ends, from the
    /// files that provide `class`. `Unknown` where nothing indexed provides
    /// it.
    fn member_ends(&self, _class: &str, _name: &str) -> MemberEnds;
    /// ONE file of a package, the one its name slot holds. For the index's
    /// own bookkeeping, where any file of the package will do. Nothing a
    /// person is shown may come from it: the package's other files are as
    /// much the package. Ask `declaration_of` for a symbol and
    /// `visible_def_candidates` for the files
    /// (`layering_tests::a_file_is_never_picked_by_its_package_name`).
    fn get_cached(&self, module_name: &str, acquire: Acquire) -> Option<std::sync::Arc<CachedModule>>;
    /// `get_cached` scoped to a querying file's VISIBILITY set (its own path +
    /// its `#include` closure) — see `ModuleIndex::get_cached_scoped`. Default:
    /// ignore the scope (identical to `get_cached`), so non-index impls and
    /// languages with no include model are unaffected. `ScopedLookup` and the
    /// pack `ModuleIndex` override it to rank same-name candidates by reachability.
    fn get_cached_scoped(
        &self,
        module_name: &str,
        _visible: &std::collections::HashSet<String>,
        acquire: Acquire,
    ) -> Option<std::sync::Arc<CachedModule>>;
    /// EVERY cached file defining `name` (the pack index's full candidate
    /// table), not just the one-winner `get_cached` view — for consumers that
    /// must weigh candidates themselves (definition-over-prototype). Default:
    /// the winner alone.
    fn def_candidates(&self, name: &str, acquire: Acquire) -> Vec<std::sync::Arc<CachedModule>>;

    /// `def_candidates` in its two parts, in the order it lists them. By
    /// default every candidate is an alternative.
    fn def_candidates_split(&self, name: &str, acquire: Acquire) -> SplitCandidates;
    /// Whether any file the index holds declares the class `name`.
    fn holds_class(&self, name: &str, acquire: Acquire) -> bool {
        self.get_cached(name, acquire).is_some() || !self.def_candidates(name, acquire).is_empty()
    }
    /// The files declaring a use-map class whose LEAF is `leaf`, under any
    /// namespace — the widening relation, read only where nothing indexed
    /// declares an identity (`ScopedLookup::use_map_candidates`). Kept apart
    /// from `def_candidates` so a leaf never answers a name lookup or wins
    /// a name slot. Path-ordered. Default: none, so nothing widens.
    fn leaf_def_candidates(&self, _leaf: &str) -> Vec<std::sync::Arc<CachedModule>>;
    /// The identity a module member names (`click.Group` → `click.core.Group`,
    /// `FileAnalysis::module_members`) in the files this lookup holds; one
    /// hop — `ScopedLookup::use_map_candidates` follows a chain. Default:
    /// none, so no member resolves.
    fn module_member_targets(&self, _module: &str, _leaf: &str, _names: &NameSpellings) -> MemberNames;
    /// `def_candidates` AS SEEN from the querying scope — the forward-
    /// resolution face of the candidate table. Raw indexes pass the full
    /// relation through; `ScopedLookup` narrows a CLOSURE-scoped origin
    /// (pack: flat linkage, where same-named candidates in unrelated TUs are
    /// different entities) to candidates connected to the asker, degrading
    /// to the scope-ranked winner. A scope with no closure axis (Perl, whose
    /// package relation is name → MANY files by design) passes the relation
    /// through — Perl's own visibility tier plugs into `CandidateSet::scoped`
    /// when it lands, never into a second mechanism here.
    fn visible_def_candidates(&self, name: &str, acquire: Acquire) -> Vec<std::sync::Arc<CachedModule>>;
    /// `visible_def_candidates`, and in the same order, by what the asker
    /// knows of which file it runs.
    fn visible_declarers(&self, name: &str, acquire: Acquire) -> Declarers;
    /// `files` in the groups `Declarers::openers` holds: those that run with
    /// the asker, then the others. One group where no asker is known.
    fn by_program(&self, files: Vec<std::sync::Arc<CachedModule>>) -> Vec<Vec<std::sync::Arc<CachedModule>>>;
    /// Whether every run that has `asker` in it has one of `files` too, a
    /// load that may be passed over made or not. Where one doesn't, what
    /// `files` declare is a guess there: a test's stand-in for a sub says
    /// nothing of the sub the rest of the project runs. True of a file no
    /// program is known for, an installed one say.
    fn always_runs_one_of(&self, asker: &std::path::Path, files: &[std::sync::Arc<CachedModule>], unseen: Unseen) -> bool;
    /// The programs `asker` runs in, as one number: two files with the same
    /// run beside the same files (`by_program`). Which of those are sure to
    /// be there is each file's own (`always_runs_one_of`).
    fn programs_of(&self, asker: &std::path::Path) -> Option<u64>;
    /// `visible_def_candidates` with its verdict: `Widened` when the name is
    /// an identity nothing indexed declares and the candidates are the
    /// same-leaf classes of other namespaces — the over-approximation dirty
    /// code wants, which every answer built on it must say out loud
    /// (`MethodResolution::CrossFile::widened`); `Member` when the name is a
    /// module member and the candidates declare what it names. A raw index
    /// never widens.
    fn visible_def_candidates_widening(
        &self,
        name: &str,
        acquire: Acquire,
    ) -> (Vec<std::sync::Arc<CachedModule>>, CandidateVerdict);
    /// The files defining a callable `name` in `package` itself, in path
    /// order: the package's own answer, whichever files fill it.
    fn declaring_files(&self, package: &str, name: &str) -> Vec<std::sync::Arc<CachedModule>>;
    /// The files that only declare a callable `name` in `package`, with no
    /// body (`sub NAME;`): what answers where `declaring_files` has none
    /// (`declared_in_package`).
    fn bodiless_files(&self, package: &str, name: &str) -> Vec<std::sync::Arc<CachedModule>>;
    /// The files that install a sub in `package` under a name the source
    /// computes (`FileAnalysis::computed_subs`).
    fn files_computing_subs(&self, package: &str) -> Vec<std::sync::Arc<CachedModule>>;
    /// The project files that put a sub `name` into a package the source
    /// computes (`ComputedSub::is_unplaced`), each as the classes it names.
    fn unplaced_installs(&self, name: &str) -> Vec<NamedClasses>;
    /// Whether `module` was looked for wherever a load would find it and is
    /// nowhere: `false` while nobody has answered.
    fn looked_for_in_vain(&self, module: &str) -> bool;
    /// Whether a project file sits at `module`'s path. It provides the module
    /// even where it declares other packages only: `use` loads it, and it
    /// brings nothing.
    fn project_file_at(&self, module: &str) -> bool;
    /// What `module` exports, over every file declaring it. `None` when no
    /// file of it is held.
    fn exports_of(&self, module: &str) -> Option<std::sync::Arc<super::ModuleExports>>;
    /// The files `origin`, read from `path`, runs in one program with: what
    /// says whose `main` it shares. `None` where this lookup has no load
    /// graph, or the file is not the project's.
    fn program_of(&self, _origin: &FileAnalysis, _path: &crate::util::canonical_path::CanonicalPath) -> Option<std::sync::Arc<dyn Program>>;
    /// What `name` is in `package` by a `use` another file of the package
    /// writes. For `main`, only a lookup scoped to a file knows which files
    /// those are.
    fn imported_elsewhere(&self, package: &str, name: &str) -> Option<super::SharedImport>;
    /// A cached module's analysis with its witness bag GUARANTEED present.
    /// Slice 2 evicts the bag from resident pack-index copies; every TYPE
    /// query that reads a foreign file's bag (the `Member` / `TypeName`
    /// cross-file chases, `def_candidates` return-type folds,
    /// cross-file field types) routes through here so the exact persisted bag
    /// rehydrates on demand. Default (Perl hub, tests, non-pack impls): a cheap
    /// `Arc` bump — those copies are never evicted. The pack `ModuleIndex`
    /// overrides it to rehydrate from its `PackBagCache` when the bag is
    /// evicted. See `docs/adr/memory-slice-2-lru.md`.
    fn bag_present(
        &self,
        cached: &std::sync::Arc<CachedModule>,
    ) -> std::sync::Arc<FileAnalysis>;
    /// A cached WORKSPACE module's analysis with cross-file ENRICHMENT
    /// applied (`docs/adr/storage-engine.md`, the always-enriched
    /// tier): gated emissions, inherited members, hash-key owners —
    /// derived through the overlay, never in-place. Consumers
    /// are FALLBACK-ON-MISS: call this only after the raw bag answered
    /// None (a miss pays one deep-copy+enrich, then the overlay caches by
    /// dep-surface fingerprint). Default: the bag-present view — impls
    /// without an overlay answer unenriched, never wrongly.
    fn enriched_present(
        &self,
        cached: &std::sync::Arc<CachedModule>,
    ) -> std::sync::Arc<FileAnalysis>;
    /// Can `enriched_present` ever hand back a view DISTINCT from the bag?
    /// The witness seams' fallback-on-miss arms ask this BEFORE calling it:
    /// when the answer is no (one-shot CLI — the overlay is long-lived-only),
    /// the retry is a guaranteed no-op, and skipping it saves a redundant
    /// per-escalation fetch — measured at 706k calls / 5.3% of a cold
    /// `--check` wall on a script-heavy corpus — plus the re-chase hazard
    /// when the LRU evicts between the two fetches. Default `true`: an
    /// implementor that overrides `enriched_present` without this probe
    /// keeps its retries.
    fn serves_enriched(&self) -> bool;
    /// A cached module's analysis whole on EVERY evictable axis — bag, refs,
    /// AND symbols present. Consumers that read more than one axis from the
    /// same copy (the diagnostics sweep, the `refs_to` matcher, `sub_info`
    /// readers, heatmap/parity enumeration) route here: a single-axis view
    /// returns the resident copy when its own axis survived but a sibling
    /// was evicted (the shred-failure degradation path), silently dropping
    /// the other axis's answers.
    fn whole_present(
        &self,
        cached: &std::sync::Arc<CachedModule>,
    ) -> std::sync::Arc<FileAnalysis>;
    /// The SYMBOLS-axis view: the resident copy whenever its symbols
    /// survived eviction, rehydrated otherwise. The @INC strip is
    /// bag-only, so the import tier — exactly the ancestor set the MRO
    /// existence walks hammer — answers with a cheap `Arc` bump instead of
    /// a whole-blob decode; the workspace tier (symbols-evicted after
    /// persist) rehydrates exactly as `whole_present` would.
    ///
    /// CONTRACT: the returned view's symbols axis is POPULATED — an empty
    /// scan result means the file genuinely declares no matching symbol,
    /// never "the axis was evicted". A reader that could answer
    /// absence-by-eviction as absence-in-fact is the silent-wrong-goto-def
    /// failure mode; implementations must rehydrate, never degrade to the
    /// resident-or-empty copy. For existence/name scans that read `symbols`
    /// plus never-evicted lanes (scopes, packages, plugin) ONLY; a consumer
    /// that also reads the bag or refs takes `whole_present`.
    fn symbols_present(
        &self,
        cached: &std::sync::Arc<CachedModule>,
    ) -> std::sync::Arc<FileAnalysis>;
    /// A sweep-scoped cross-file consult verdict: "what did candidate `path`
    /// contribute to this (point-free) query". `None` = not remembered.
    /// The default remembers nothing — only an index under an open sweep
    /// (the CLI's whole-corpus diagnostics) serves these. The seam exists
    /// because the SESSION memo is thread-local and per-verb, while a batch
    /// sweep's repeats span files and rayon workers: without a shared tier,
    /// every file's build re-chases every (query, candidate) pair the sweep
    /// already settled — the measured n² on package-main corpora.
    fn sweep_consult_answer(
        &self,
        path: &std::path::Path,
        key: &crate::model::witnesses::ConsultVerdictKey,
    ) -> Option<(std::sync::Arc<crate::model::witnesses::ReducedValue>, crate::model::witnesses::Binders, crate::util::query_budget::Charge)>;
    /// Remember a sweep-scoped verdict, and the binders of its key the
    /// answer read. No-op by default.
    fn remember_sweep_consult(
        &self,
        path: &std::path::Path,
        key: &crate::model::witnesses::ConsultVerdictKey,
        value: &crate::model::witnesses::ReducedValue,
        read: crate::model::witnesses::Binders,
        cost: crate::util::query_budget::Charge,
    );
    /// May `cached`'s file declare a member named `name` attributed to
    /// package `class`? The rows-backed pre-filter for the ancestor walk's
    /// per-candidate existence probe (`docs/prompt-relational-iteration.md`):
    /// `false` licenses skipping the `symbols_present` rehydrate outright, so
    /// it requires POSITIVE evidence of absence — a store that covers the
    /// file and holds no matching sym row. Everything else — no store, file
    /// never shredded, a resident (unevicted) copy, post-shred plugin
    /// emissions — answers `true`, which is this default: an implementor
    /// that cannot prove absence inherits the decode, never the skip.
    fn candidate_may_declare(
        &self,
        cached: &std::sync::Arc<CachedModule>,
        name: &str,
        class: &str,
    ) -> bool;
    /// The registry-sweep sibling of `candidate_may_declare`: can `cached`'s
    /// BAG hold any witness for a class-keyed attachment named `name`
    /// (`Member{class, name}` when `attributed`, `Member{.., name, Holds}`
    /// otherwise)? Rows half only — the chase-shape gates (declared
    /// parents, dynamic parents, rails, the unrowed
    /// residue) live at the call site, which owns the chase semantics.
    /// Same three-valued fail-open contract as `candidate_may_declare`;
    /// default `true` (an impl without a row store cannot speak).
    fn candidate_bag_may_answer(
        &self,
        cached: &std::sync::Arc<CachedModule>,
        name: &str,
        class: &str,
        attributed: bool,
    ) -> bool;
    /// The ROWS-axes view — refs AND symbols populated: the backward-walk
    /// matcher's axes (usage sites + declaration sites). The @INC strip is
    /// bag-only, so import-tier copies answer resident; the workspace strip
    /// (bag + refs + symbols) rehydrates.
    ///
    /// CONTRACT: the returned view's refs and symbols are POPULATED — an
    /// empty match result means the file genuinely holds no matching
    /// site, never "the axis was evicted". Absence-by-eviction here is
    /// `references` silently under-reporting with no error; implementations
    /// must rehydrate, never degrade to the resident-or-empty copy. The BAG
    /// is NOT promised: a consumer whose match needs query-time type
    /// inference — a name-matching ref whose verdict isn't baked
    /// (`Ref::match_verdict_baked`) — upgrades that file to `whole_present`.
    fn refs_present(
        &self,
        cached: &std::sync::Arc<CachedModule>,
    ) -> std::sync::Arc<FileAnalysis>;
    /// Every indexed file holding at least one ref row keyed by one of
    /// `keys` — the relational reverse index's candidate-file retrieval
    /// (`SELECT DISTINCT path … WHERE name_id IN keys`). The backward walk
    /// rehydrates these and runs the one matcher over them. Default: empty
    /// (impls without a row store contribute no candidates; the resident
    /// sweep still covers their files).
    fn ref_candidate_paths(&self, _keys: &[String]) -> Vec<crate::util::canonical_path::CanonicalPath>;
    /// Every path this index has SHREDDED into the relational row store
    /// (the `files` table — the single "rows present" marker). A file in
    /// this set but ABSENT from `ref_candidate_paths(keys)` has no ref or
    /// sym row for those names, so — rows over-approximate references — it
    /// provably matches nothing and the backward walk can skip rehydrating
    /// it. Empty (default, or no row store) ⇒ no narrowing; the resident
    /// sweep whole-views every gate-passing file as before. `docs/adr/
    /// relational-ref-index.md`.
    fn ref_indexed_paths(&self) -> std::collections::HashSet<crate::util::canonical_path::CanonicalPath>;
    /// Hand `read` the project's files that call `name`, in the order of their
    /// paths, each with its calls of it, and the project's own index: what a
    /// caller passes is read as its file sees the project, not as the asker's
    /// does. No file is opened to find them.
    fn with_callers(&self, name: &str, read: &mut super::ReadCallers);
    /// Path-keyed cached-module lookup — the retrieval above hands back
    /// paths; this maps them onto the resident registration (for the
    /// visibility gate + whole-copy rehydration). Default `None`.
    fn cached_by_path(
        &self,
        _path: &crate::util::canonical_path::CanonicalPath,
    ) -> Option<std::sync::Arc<CachedModule>>;
    /// The file whose text is `source`: whoever wrote a value that names a
    /// part of its file (`witnesses::Local`).
    fn file_of_source(&self, source: crate::model::witnesses::SourceMark) -> Option<Wrote<'_>>;
    /// Parent classes of `module_name` — the UNION over every file
    /// declaring the package (any file may push `@ISA` / `use parent`; the
    /// name-slot winner alone hides a losing file's edges). Winner-file
    /// parents come first (candidates are path-ordered), so the DFS MRO
    /// stays deterministic. The `packages` lane is never evicted, so the
    /// raw candidate analyses answer without rehydration.
    /// What it forwards to comes the same way.
    fn above_cached(&self, module_name: &str) -> Above;
    fn modules_with_symbol(&self, name: &str) -> Vec<String>;
    /// Whether `module` is in `modules_with_symbol(name)`, without
    /// materializing the bucket: a per-query membership test.
    fn module_has_symbol(&self, name: &str, module: &str) -> bool;
    fn find_exporters(&self, func_name: &str) -> Vec<String>;
    /// The search path this index locates dependencies through (the
    /// dependency map's search roots), most-preferred first, ALREADY
    /// CANONICAL (canonicalized once when the map was read, never per
    /// query: this is read on request paths). Shared, so the common origin
    /// — one with no `use lib` of its own — builds its axis with an Arc
    /// clone and no filesystem I/O at all. Default empty (an index with no
    /// module universe), which makes the search-path axis transparent
    /// rather than blind.
    fn search_roots(&self) -> std::sync::Arc<Vec<std::path::PathBuf>>;
    /// The role recorded for the file at `path`; `None` when this lookup
    /// holds no file there (the default: a lookup without a path home).
    fn file_role(&self, _path: &crate::util::canonical_path::CanonicalPath) -> Option<FileRole>;
    /// The workspace root, for resolving an origin's relative `use lib`
    /// entries — Perl resolves those against the process CWD, which for a
    /// language server is the project root.
    fn workspace_root_path(&self) -> Option<std::path::PathBuf>;
    /// The on-disk path a module name resolves to (Perl module goto-def).
    /// Default `None` for impls without a path map.
    fn module_path_cached(&self, _module_name: &str) -> Option<crate::util::canonical_path::CanonicalPath>;
    /// Whether this lookup is bound to one asker's visibility
    /// (`ScopedLookup`). What a query sees depends on it, so a receiver
    /// frozen through one view answers only readers holding the same view
    /// (`ReceiverView`).
    fn is_scoped(&self) -> bool;
    /// The querying file's include closure, when this lookup is bound to a
    /// file whose language includes files (`VisibilityAxis::IncludeClosure`):
    /// its own canonical path + the visible set (self path ∪ include closure,
    /// canonical strings). `None` for an unscoped index and for every other
    /// axis: Perl, PHP and Python uses are never gated by a closure. The
    /// backward reference gate mints a target's `def_paths` from this so
    /// def→uses matching runs under the SAME visibility forward resolution
    /// uses (`resolve::pack_def_paths`).
    fn include_scope(
        &self,
    ) -> Option<(&std::path::Path, &std::collections::HashSet<String>)>;
    /// Scope-less BY RULE (`VisibilityAxis::Flat` — a name-keyed pack):
    /// consumers that degrade a closure scope to agreement folds admit the
    /// FULL candidate table under it. `false` everywhere else, including
    /// `Transparent` ("no rule known yet") — an unwarmed host origin must
    /// not suddenly sweep the pack candidate table.
    fn flat_scope(&self) -> bool;
    fn for_each_cached(&self, f: &mut dyn FnMut(&str, &std::sync::Arc<CachedModule>));
    /// Visit every distinct cached FILE exactly once. `for_each_cached` is
    /// keyed by NAME with one winner per key, so a pack file that loses every
    /// name tie (two fixtures both declaring `is_scope`) is invisible there —
    /// any whole-project sweep (find-references, macro variants, include
    /// reverse) must use this instead. Default: path-dedup over
    /// `for_each_cached` (correct for the Perl hub, whose module-name keys
    /// are unique per file); the pack index overrides with its complete
    /// per-file candidate table.
    fn for_each_cached_file(&self, f: &mut dyn FnMut(&std::sync::Arc<CachedModule>));
    /// The WORKSPACE-role subset of `for_each_cached_file`. Default: none.
    fn for_each_workspace_file(&self, _f: &mut dyn FnMut(&std::sync::Arc<CachedModule>));
    /// `visit` returns `Break` to stop the walk — and, more importantly, the
    /// per-candidate rehydrates behind it: entity resolution decodes each
    /// bridging module's symbols, so a first-match caller that cannot stop
    /// the iteration pays a decode per plugin file in the workspace for
    /// answers it already has.
    fn for_each_entity_bridged_to(
        &self,
        class_name: &str,
        f: &mut dyn FnMut(
            &str,
            &std::sync::Arc<CachedModule>,
            &Symbol,
        ) -> std::ops::ControlFlow<()>,
    );
    /// The bridged walk for a caller that wants one NAMED entity — the
    /// first-match-by-name consumers (the MRO walk's bridged arm, the
    /// opaque-return check, the registry's bridged consult). `name` is a
    /// pre-filter LICENSE, not a semantic change: the visitor still sees
    /// every entity of every candidate it reaches, but an implementor with
    /// a row store may skip candidates that provably declare nothing named
    /// `name` — killing the per-miss decode of every bridging module. The
    /// default ignores the hint (fail-open) and delegates.
    fn for_each_entity_bridged_to_named(
        &self,
        class_name: &str,
        name: &str,
        f: &mut dyn FnMut(
            &str,
            &std::sync::Arc<CachedModule>,
            &Symbol,
        ) -> std::ops::ControlFlow<()>,
    );
    /// The bridged walk for a HANDLER reader: also reaches handlers whose
    /// owner is a receiver the index settles to `class_name`. The default
    /// has no settled views to ask and delegates.
    fn for_each_handler_bridged_to(
        &self,
        class_name: &str,
        f: &mut dyn FnMut(
            &str,
            &std::sync::Arc<CachedModule>,
            &Symbol,
        ) -> std::ops::ControlFlow<()>,
    );
    /// Direct children/composers of `class`: the `children_index`
    /// inverse, depth 1 (the graph walker supplies transitivity).
    fn direct_children_of(&self, class: &str) -> Vec<String>;
    /// Template specializations of `primary` as (spec, module) pairs — the
    /// cross-file half of the graph's `Specializes` family edge (the local
    /// half reads `FileAnalysis.pack.specializes`). Default: none (the Perl hub
    /// and language-less impls have no specialization index).
    fn direct_specializations_of(&self, _primary: &str) -> Vec<(String, String)>;
    /// The registered files with a directive resolving to `header` (a
    /// canonical path) — the inverse of `IncludeDirective::target`, each
    /// rechecked against its current analysis. Default: none (no include
    /// index).
    fn includers_of(&self, _header: &str) -> Vec<std::sync::Arc<CachedModule>>;
    /// Registration-time loader-config shapes: every (load_name, slot, shape)
    /// projected from `PluginLoad` facts across the workspace —
    /// INCLUDING packageless entrypoint scripts, which never enter the
    /// module cache.
    fn for_each_loader_shape(&self, f: &mut dyn FnMut(&str, &ConfigSlot, &InferredType));
    /// Loadable module names matching `prefix` for completion, with the
    /// role of the file a held name loads from — `None` is a name the
    /// dependency map lists but nothing has landed. Defaults empty so
    /// lookups that have no module universe stay honest without stubbing.
    fn complete_module_names(&self, _prefix: &str) -> Vec<(String, Option<FileRole>)>;
    /// Every name a class may be loaded by or declared under: what the files
    /// held declare, and what the dependency map places unread. A name here
    /// is a lead, not a declaration (`class_declared` says that). Order and
    /// repeats are the tables'. Default: none.
    fn for_each_class_name(&self, _f: &mut dyn FnMut(&str));
    /// Every name the files held declare in one of their language's name
    /// tables, with the role of the file, then every name the dependency map
    /// places unread (`None`). Order and repeats are the tables'; `f` must
    /// not ask the index. Default: none.
    fn for_each_filed_name(&self, _f: &mut dyn FnMut(&str, NameTable, Option<FileRole>));
    /// What of the names a file may reach this index can list. Default:
    /// nothing, so a missing name proves nothing.
    fn names_seen(&self) -> NamesSeen;
    /// Completion-GATHERING mirror of `get_cached_scoped`: every registered
    /// name starting with `prefix` that has a definition candidate inside
    /// `visible` (canonical paths — the querying file's `#include` closure).
    /// No global fallback — a file is never offered symbols from headers it
    /// doesn't include. Defaults empty (the Perl hub has no closure model).
    fn visible_defs_with_prefix(
        &self,
        _prefix: &str,
        _visible: &std::collections::HashSet<String>,
    ) -> Vec<(String, std::sync::Arc<CachedModule>)>;
}

/// The answers a `CrossFileLookup` gives when it has nothing of its own to
/// say: an implementor names each method it takes this way, and spells the
/// rest. The trait has no defaults, so a new method is a compile error in
/// every implementor until each one decides (a handle over an index that took
/// a default would answer for the index without asking it).
macro_rules! lookup_defaults {
    ($($m:ident),* $(,)?) => { $( $crate::model::file_analysis::lookup_defaults!(@one $m); )* };
    (@one identity) => {
        fn identity(&self) -> usize {
            self as *const Self as *const () as usize
        }
    };
    (@one ancestry_identity) => {
        fn ancestry_identity(&self, _class: &str) -> usize {
            $crate::model::file_analysis::CrossFileLookup::identity(self)
        }
    };
    (@one resolution_epoch) => {
        fn resolution_epoch(&self) -> u64 {
            0
        }
    };
    (@one stored_rows) => {
        fn stored_row(
            &self,
            _path: &std::path::Path,
        _stamp: u64,
            _key: &$crate::model::witnesses::solver::stored::StoredKey,
        ) -> Option<std::sync::Arc<$crate::model::witnesses::solver::stored::StoredRow>> {
            None
        }
        fn reserve_stored_row(&self, _path: &std::path::Path, _stamp: u64, _key: &$crate::model::witnesses::solver::stored::StoredKey) -> bool {
            false
        }
        fn record_stored_row(
            &self,
            _path: &std::path::Path,
        _stamp: u64,
            _key: &$crate::model::witnesses::solver::stored::StoredKey,
            _row: $crate::model::witnesses::solver::stored::StoredRow,
        ) {
        }
    };
    (@one callable_ends) => {
        fn callable_ends(&self, _name: &str) -> Option<$crate::model::witnesses::Ends> {
            None
        }
    };
    (@one callable_never_completes) => {
        fn callable_never_completes(&self, _name: &str) -> bool {
            false
        }
    };
    (@one callable_declared) => {
        fn callable_declared(&self, name: &str) -> bool {
            let mut found = false;
            self.for_each_cached(&mut |_, c| found |= self.symbols_present(c).symbols().callables_named(name).next().is_some());
            found
        }
    };
    (@one member_ends) => {
        fn member_ends(&self, _class: &str, _name: &str) -> $crate::model::file_analysis::MemberEnds {
            $crate::model::file_analysis::MemberEnds::Unknown
        }
    };
    (@one get_cached_scoped) => {
        fn get_cached_scoped(
            &self,
            module_name: &str,
            _visible: &std::collections::HashSet<String>,
            acquire: $crate::model::file_analysis::Acquire,
        ) -> Option<std::sync::Arc<$crate::model::file_analysis::CachedModule>> {
            self.get_cached(module_name, acquire)
        }
    };
    (@one def_candidates) => {
        fn def_candidates(&self, name: &str, acquire: $crate::model::file_analysis::Acquire) -> Vec<std::sync::Arc<$crate::model::file_analysis::CachedModule>> {
            self.get_cached(name, acquire).into_iter().collect()
        }
    };
    (@one def_candidates_split) => {
        fn def_candidates_split(&self, name: &str, acquire: $crate::model::file_analysis::Acquire) -> $crate::model::file_analysis::SplitCandidates {
            (self.def_candidates(name, acquire), Vec::new())
        }
    };
    (@one leaf_def_candidates) => {
        fn leaf_def_candidates(&self, _leaf: &str) -> Vec<std::sync::Arc<$crate::model::file_analysis::CachedModule>> {
            Vec::new()
        }
    };
    (@one module_member_targets) => {
        fn module_member_targets(&self, _module: &str, _leaf: &str, _names: &$crate::model::file_analysis::NameSpellings) -> $crate::model::file_analysis::MemberNames {
            Default::default()
        }
    };
    (@one visible_def_candidates) => {
        fn visible_def_candidates(&self, name: &str, acquire: $crate::model::file_analysis::Acquire) -> Vec<std::sync::Arc<$crate::model::file_analysis::CachedModule>> {
            self.def_candidates(name, acquire)
        }
    };
    (@one visible_declarers) => {
        fn visible_declarers(&self, name: &str, acquire: $crate::model::file_analysis::Acquire) -> $crate::model::file_analysis::Declarers {
            let (copies, openers) = self.def_candidates_split(name, acquire);
            $crate::model::file_analysis::Declarers { copies, openers: self.by_program(openers) }
        }
    };
    (@one by_program) => {
        fn by_program(&self, files: Vec<std::sync::Arc<$crate::model::file_analysis::CachedModule>>) -> Vec<Vec<std::sync::Arc<$crate::model::file_analysis::CachedModule>>> {
            vec![files]
        }
    };
    (@one always_runs_one_of) => {
        fn always_runs_one_of(&self, _asker: &std::path::Path, _files: &[std::sync::Arc<$crate::model::file_analysis::CachedModule>], _unseen: $crate::model::file_analysis::Unseen) -> bool {
            true
        }
    };
    (@one programs_of) => {
        fn programs_of(&self, _asker: &std::path::Path) -> Option<u64> {
            None
        }
    };
    (@one visible_def_candidates_widening) => {
        fn visible_def_candidates_widening(
            &self,
            name: &str,
            acquire: $crate::model::file_analysis::Acquire,
        ) -> (Vec<std::sync::Arc<$crate::model::file_analysis::CachedModule>>, $crate::model::file_analysis::CandidateVerdict) {
            (self.visible_def_candidates(name, acquire), $crate::model::file_analysis::CandidateVerdict::Exact)
        }
    };
    (@one declaring_files) => {
        fn declaring_files(&self, package: &str, name: &str) -> Vec<std::sync::Arc<$crate::model::file_analysis::CachedModule>> {
            let mut files = self.def_candidates(package, $crate::model::file_analysis::Acquire::Land);
            files.retain(|c| self.symbols_present(c).has_sub_in_package(name, package));
            files
        }
    };
    (@one bodiless_files) => {
        fn bodiless_files(&self, _package: &str, _name: &str) -> Vec<std::sync::Arc<$crate::model::file_analysis::CachedModule>> {
            Vec::new()
        }
    };
    (@one looked_for_in_vain) => {
        fn looked_for_in_vain(&self, _module: &str) -> bool {
            false
        }
    };
    (@one files_computing_subs) => {
        fn files_computing_subs(&self, package: &str) -> Vec<std::sync::Arc<$crate::model::file_analysis::CachedModule>> {
            let mut files = self.def_candidates(package, $crate::model::file_analysis::Acquire::Held);
            files.retain(|c| c.analysis.computed_subs.iter().any(|s| s.fills() == package));
            files
        }
    };
    (@one unplaced_installs) => {
        fn unplaced_installs(&self, _name: &str) -> Vec<$crate::model::file_analysis::NamedClasses> {
            Vec::new()
        }
    };
    (@one project_file_at) => {
        fn project_file_at(&self, _module: &str) -> bool {
            false
        }
    };
    (@one exports_of) => {
        fn exports_of(&self, module: &str) -> Option<std::sync::Arc<$crate::model::file_analysis::ModuleExports>> {
            let files = self.visible_def_candidates(module, $crate::model::file_analysis::Acquire::Land);
            (!files.is_empty()).then(|| std::sync::Arc::new($crate::model::file_analysis::ModuleExports::of(module, &files, self)))
        }
    };
    (@one program_of) => {
        fn program_of(
            &self,
            _origin: &$crate::model::file_analysis::FileAnalysis,
            _path: &$crate::util::canonical_path::CanonicalPath,
        ) -> Option<std::sync::Arc<dyn $crate::model::file_analysis::Program>> {
            None
        }
    };
    (@one imported_elsewhere) => {
        fn imported_elsewhere(&self, _package: &str, _name: &str) -> Option<$crate::model::file_analysis::SharedImport> {
            None
        }
    };
    (@one bag_present) => {
        fn bag_present(
            &self,
            cached: &std::sync::Arc<$crate::model::file_analysis::CachedModule>,
        ) -> std::sync::Arc<$crate::model::file_analysis::FileAnalysis> {
            cached.analysis.clone()
        }
    };
    (@one enriched_present) => {
        fn enriched_present(
            &self,
            cached: &std::sync::Arc<$crate::model::file_analysis::CachedModule>,
        ) -> std::sync::Arc<$crate::model::file_analysis::FileAnalysis> {
            self.bag_present(cached)
        }
    };
    (@one serves_enriched) => {
        fn serves_enriched(&self) -> bool {
            true
        }
    };
    (@one whole_present) => {
        fn whole_present(
            &self,
            cached: &std::sync::Arc<$crate::model::file_analysis::CachedModule>,
        ) -> std::sync::Arc<$crate::model::file_analysis::FileAnalysis> {
            cached.analysis.clone()
        }
    };
    (@one symbols_present) => {
        fn symbols_present(
            &self,
            cached: &std::sync::Arc<$crate::model::file_analysis::CachedModule>,
        ) -> std::sync::Arc<$crate::model::file_analysis::FileAnalysis> {
            self.whole_present(cached)
        }
    };
    (@one sweep_consult_answer) => {
        fn sweep_consult_answer(
            &self,
            path: &std::path::Path,
            key: &$crate::model::witnesses::ConsultVerdictKey,
        ) -> Option<(std::sync::Arc<$crate::model::witnesses::ReducedValue>, $crate::model::witnesses::Binders, $crate::util::query_budget::Charge)> {
            let _ = (path, key);
            None
        }
    };
    (@one remember_sweep_consult) => {
        fn remember_sweep_consult(
            &self,
            path: &std::path::Path,
            key: &$crate::model::witnesses::ConsultVerdictKey,
            value: &$crate::model::witnesses::ReducedValue,
            read: $crate::model::witnesses::Binders,
            cost: $crate::util::query_budget::Charge,
        ) {
            let _ = (path, key, value, read, cost);
        }
    };
    (@one candidate_may_declare) => {
        fn candidate_may_declare(
            &self,
            cached: &std::sync::Arc<$crate::model::file_analysis::CachedModule>,
            name: &str,
            class: &str,
        ) -> bool {
            let _ = (cached, name, class);
            true
        }
    };
    (@one candidate_bag_may_answer) => {
        fn candidate_bag_may_answer(
            &self,
            cached: &std::sync::Arc<$crate::model::file_analysis::CachedModule>,
            name: &str,
            class: &str,
            attributed: bool,
        ) -> bool {
            let _ = (cached, name, class, attributed);
            true
        }
    };
    (@one refs_present) => {
        fn refs_present(
            &self,
            cached: &std::sync::Arc<$crate::model::file_analysis::CachedModule>,
        ) -> std::sync::Arc<$crate::model::file_analysis::FileAnalysis> {
            self.whole_present(cached)
        }
    };
    (@one from_any_thread) => {
        fn from_any_thread(&self) -> Option<&(dyn $crate::model::file_analysis::CrossFileLookup + Sync)> {
            None
        }
    };
    (@one ref_candidate_paths) => {
        fn ref_candidate_paths(&self, _keys: &[String]) -> Vec<$crate::util::canonical_path::CanonicalPath> {
            Vec::new()
        }
    };
    (@one ref_indexed_paths) => {
        fn ref_indexed_paths(&self) -> std::collections::HashSet<$crate::util::canonical_path::CanonicalPath> {
            std::collections::HashSet::new()
        }
    };
    (@one with_callers) => {
        fn with_callers(&self, _name: &str, _read: &mut $crate::model::file_analysis::ReadCallers) {
        }
    };
    (@one cached_by_path) => {
        fn cached_by_path(
            &self,
            _path: &$crate::util::canonical_path::CanonicalPath,
        ) -> Option<std::sync::Arc<$crate::model::file_analysis::CachedModule>> {
            None
        }
    };
    (@one file_of_source) => {
        fn file_of_source(&self, _source: $crate::model::witnesses::SourceMark) -> Option<$crate::model::file_analysis::Wrote<'_>> {
            None
        }
    };
    (@one above_cached) => {
        fn above_cached(&self, module_name: &str) -> $crate::model::file_analysis::Above {
            let mut out = $crate::model::file_analysis::Above::default();
            // A module member's parents are those of the class it names.
            let (cands, verdict) = self.visible_def_candidates_widening(module_name, $crate::model::file_analysis::Acquire::Land);
            let declared = verdict.identity(module_name);
            for c in cands {
                out.add(c.analysis.declared_parents(declared), c.analysis.declared_forwards(declared));
            }
            out
        }
    };
    (@one module_has_symbol) => {
        fn module_has_symbol(&self, name: &str, module: &str) -> bool {
            self.modules_with_symbol(name).iter().any(|m| m == module)
        }
    };
    (@one search_roots) => {
        fn search_roots(&self) -> std::sync::Arc<Vec<std::path::PathBuf>> {
            std::sync::Arc::new(Vec::new())
        }
    };
    (@one file_role) => {
        fn file_role(&self, _path: &$crate::util::canonical_path::CanonicalPath) -> Option<$crate::model::file_analysis::FileRole> {
            None
        }
    };
    (@one workspace_root_path) => {
        fn workspace_root_path(&self) -> Option<std::path::PathBuf> {
            None
        }
    };
    (@one module_path_cached) => {
        fn module_path_cached(&self, _module_name: &str) -> Option<$crate::util::canonical_path::CanonicalPath> {
            None
        }
    };
    (@one is_scoped) => {
        fn is_scoped(&self) -> bool {
            false
        }
    };
    (@one include_scope) => {
        fn include_scope(
            &self,
        ) -> Option<(&std::path::Path, &std::collections::HashSet<String>)> {
            None
        }
    };
    (@one flat_scope) => {
        fn flat_scope(&self) -> bool {
            false
        }
    };
    (@one for_each_cached_file) => {
        fn for_each_cached_file(&self, f: &mut dyn FnMut(&std::sync::Arc<$crate::model::file_analysis::CachedModule>)) {
            let mut seen: std::collections::HashSet<std::path::PathBuf> =
                std::collections::HashSet::new();
            self.for_each_cached(&mut |_n, cached| {
                if seen.insert(cached.path.to_path_buf()) {
                    f(cached);
                }
            });
        }
    };
    (@one for_each_workspace_file) => {
        fn for_each_workspace_file(&self, _f: &mut dyn FnMut(&std::sync::Arc<$crate::model::file_analysis::CachedModule>)) {}
    };
    (@one for_each_entity_bridged_to_named) => {
        fn for_each_entity_bridged_to_named(
            &self,
            class_name: &str,
            name: &str,
            f: &mut dyn FnMut(
                &str,
                &std::sync::Arc<$crate::model::file_analysis::CachedModule>,
                &$crate::model::file_analysis::Symbol,
            ) -> std::ops::ControlFlow<()>,
        ) {
            let _ = name;
            self.for_each_entity_bridged_to(class_name, f)
        }
    };
    (@one for_each_handler_bridged_to) => {
        fn for_each_handler_bridged_to(
            &self,
            class_name: &str,
            f: &mut dyn FnMut(
                &str,
                &std::sync::Arc<$crate::model::file_analysis::CachedModule>,
                &$crate::model::file_analysis::Symbol,
            ) -> std::ops::ControlFlow<()>,
        ) {
            self.for_each_entity_bridged_to(class_name, f)
        }
    };
    (@one direct_specializations_of) => {
        fn direct_specializations_of(&self, _primary: &str) -> Vec<(String, String)> {
            Vec::new()
        }
    };
    (@one includers_of) => {
        fn includers_of(&self, _header: &str) -> Vec<std::sync::Arc<$crate::model::file_analysis::CachedModule>> {
            Vec::new()
        }
    };
    (@one complete_module_names) => {
        fn complete_module_names(&self, _prefix: &str) -> Vec<(String, Option<$crate::model::file_analysis::FileRole>)> {
            Vec::new()
        }
    };
    (@one for_each_class_name) => {
        fn for_each_class_name(&self, _f: &mut dyn FnMut(&str)) {}
    };
    (@one for_each_filed_name) => {
        fn for_each_filed_name(
            &self,
            _f: &mut dyn FnMut(&str, $crate::model::file_analysis::NameTable, Option<$crate::model::file_analysis::FileRole>),
        ) {
        }
    };
    (@one names_seen) => {
        fn names_seen(&self) -> $crate::model::file_analysis::NamesSeen {
            Default::default()
        }
    };
    (@one visible_defs_with_prefix) => {
        fn visible_defs_with_prefix(
            &self,
            _prefix: &str,
            _visible: &std::collections::HashSet<String>,
        ) -> Vec<(String, std::sync::Arc<$crate::model::file_analysis::CachedModule>)> {
            Vec::new()
        }
    };
}
pub(crate) use lookup_defaults;

/// The package that declares `package::name`: `package` itself, or the one it
/// has the name from, by a `use` or from a file loaded into it with no package
/// of its own. A module that exports what it imported hands on a name it
/// declares nowhere. A name changed on the way has no one spelling to answer
/// under, so the walk stops there.
pub(crate) fn declaring_package(index: &dyn CrossFileLookup, package: &str, name: &str) -> Option<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut at = package.to_string();
    while index.declaring_files(&at, name).is_empty() {
        let from = index.imported_elsewhere(&at, name).filter(|s| !s.keyword && s.remote == name)?;
        seen.push(std::mem::replace(&mut at, from.module));
        if seen.contains(&at) {
            return None;
        }
    }
    Some(at)
}

/// What `name` is in `package` by a `use` in an installed module's file.
/// `main` is no installed module.
pub(crate) fn imported_by_installed(index: &dyn CrossFileLookup, package: &str, name: &str) -> Option<super::SharedImport> {
    if package == crate::model::conventions::PERL_ROOT_PACKAGE {
        return None;
    }
    let files = index.visible_def_candidates(package, Acquire::Held);
    files.iter().filter(|file| index.file_role(&file.path) == Some(FileRole::Dependency)).find_map(|file| {
        let scope = super::ImportScope::in_package(package);
        file.analysis.imports.in_scope(scope).rev().find_map(|import| import.shared(name, index))
    })
}

/// The files one file runs with (`CrossFileLookup::program_of`). Every
/// package-less script fills `main`, so `main` in one program is not `main`
/// in another; a package with a name of its own is one package everywhere.
pub trait Program: Send + Sync {
    fn runs(&self, path: &crate::util::canonical_path::CanonicalPath) -> bool;
    /// How many programs run both files, a program being a file nothing
    /// loads with all it reaches.
    fn shared(&self, path: &crate::util::canonical_path::CanonicalPath) -> usize;
    /// Whether every program that runs this file runs one of `files`.
    fn always_runs_one_of(&self, files: &[std::sync::Arc<CachedModule>], unseen: Unseen) -> bool;
    /// The programs that run this file (`CrossFileLookup::programs_of`).
    fn number(&self) -> Option<u64>;
    /// Whether a project file loads this one.
    fn is_loaded(&self) -> bool;
    /// Those of `files` tied to this one: a program runs both, or runs this
    /// one with another of `files` that is tied to it.
    fn tied(&self, files: &[crate::util::canonical_path::CanonicalPath]) -> std::collections::HashSet<crate::util::canonical_path::CanonicalPath>;
    /// What `name` is in `package` by a `use` in another file.
    fn imported_elsewhere(&self, package: &str, name: &str, index: &dyn CrossFileLookup) -> Option<super::SharedImport>;
    /// How sure it is that a `use` in another file has brought `name` into
    /// `package`. `None` where no file run with this one has such a `use`.
    fn importer(&self, package: &str, name: &str, index: &dyn CrossFileLookup) -> Option<super::Importer>;
}

/// A `CrossFileLookup` decorator scoped to ONE querying file's include-closure
/// visibility. Every cross-file resolution routed through it ranks same-name
/// candidates by reachability (`get_cached` → `inner.get_cached_scoped`), so a
/// file resolves `class Box` to the `Box` it can actually see — not an unrelated
/// file's same-named class (C's flat linkage). Wrap the pack index once per
/// request at the LSP/CLI entry point; every downstream `get_cached` inherits
/// the scope with no threaded parameter. `visible` empty ⇒ transparent
/// (Perl / unwarmed on-open). `docs/adr/macro-handling.md`.
pub struct ScopedLookup<'a> {
    inner: &'a dyn CrossFileLookup,
    visible: std::collections::HashSet<String>,
    self_path: Option<std::path::PathBuf>,
    /// How THIS origin decides which same-named candidates it can see.
    /// The scope carries its own rule, so the decorator never asks what
    /// language it is serving.
    axis: VisibilityAxis,
    /// The files that share the asker's `main`; `None` when nothing says.
    program: Option<std::sync::Arc<dyn Program>>,
    /// The package every file without a `package` line shares, in a language
    /// that has one (`NameSpellings::root_package`).
    root_package: Option<std::borrow::Cow<'static, str>>,
    /// The index and the analysis this scopes it to. Two scopes built for
    /// one origin answer alike, so what one of them worked out the other
    /// reads: a sweep builds a scope per walk on every worker.
    identity: usize,
}

/// The rule an origin's language uses to decide which of a name's
/// candidates it can see, and in what order.
///
/// This is the ONE place a visibility model is named. A consumer asks the
/// axis, never "is this pack" — a new model (a `use`-closure tier, an
/// explicit module map) is a variant here and every projection over the
/// `CandidateSet` inherits it by construction.
#[derive(Debug, Clone, Default)]
pub enum VisibilityAxis {
    /// No model: every candidate is visible, unranked. An origin whose
    /// language has no visibility rule, or one whose scope is not yet
    /// known (an unwarmed on-open doc).
    #[default]
    Transparent,
    /// Everything visible BY RULE — a name-keyed pack language (PHP,
    /// Python) whose imports name modules, not paths: same-named
    /// workspace candidates are genuine siblings, never closure-scoped.
    /// Distinct from `Transparent` ("no rule known yet"): a Flat scope
    /// deliberately mints NO `def_paths` gate and admits the full
    /// candidate table where a closure scope degrades to agreement
    /// folds. The scope-less base every name-keyed axis shares; an origin
    /// that carries pins gets `UseMap` instead.
    Flat,
    /// Flat linkage narrowed by the asker's OWN use-map: a name-keyed pack
    /// whose file says what each leaf means (`use A\B\Collection;`, its own
    /// `class Collection` under `namespace A\B`). A pinned leaf's candidates
    /// are exactly the declarations under that namespace — a same-leaf
    /// class in a namespace the file never named is NOT visible, however
    /// common it is (three `Request`s, three `Collection`s in one Laravel
    /// tree). An unpinned leaf admits the full table, the file's own
    /// namespace ranked first. Scope-less like `Flat` for every closure
    /// consumer (no `def_paths` gate, `flat_scope` set).
    UseMap(std::sync::Arc<UseMapPins>),
    /// Flat linkage (C): a candidate is visible when the asker's `#include`
    /// closure reaches it, or when it includes the asker back.
    IncludeClosure,
    /// Search-path order (Perl `@INC`): a candidate is visible when it
    /// lives under one of the asker's roots, and ranks by that root's
    /// position — the asker's own `use lib` first, then project libs, then
    /// system. Empty ⇒ behaves as `Transparent`: an origin whose roots are
    /// unknown must not have its answers narrowed to nothing.
    SearchPath(SearchPath),
}

/// The roots one asker loads modules from, most-preferred first.
#[derive(Debug, Clone, Default, Hash)]
pub struct SearchPath {
    /// What its `use lib` lines name.
    own: Vec<OwnRoot>,
    /// The index's search roots: canonical, one list for every asker.
    shared: std::sync::Arc<Vec<std::path::PathBuf>>,
    /// Its directory, where a line is spelled in part: of the folders the
    /// line may name, the one nearest here comes first.
    near: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Hash)]
enum OwnRoot {
    /// A canonical directory.
    At(std::path::PathBuf),
    /// Spelled in part, and where a relative one may start.
    Spelled(PathShape, Vec<std::path::PathBuf>),
}

impl SearchPath {
    fn is_empty(&self) -> bool {
        self.own.is_empty() && self.shared.is_empty()
    }

    /// Which root `path` is under, then how far that root is from the asker.
    fn rank(&self, path: &std::path::Path) -> Option<(usize, usize)> {
        let own = self.own.iter().map(|root| match root {
            OwnRoot::At(dir) => path.starts_with(dir).then_some((dir.as_path(), 0)),
            OwnRoot::Spelled(shape, from) => {
                let dir = path.ancestors().skip(1).find(|dir| shape.names_folder(dir, from))?;
                Some((dir, self.steps_to(dir)))
            }
        });
        let shared = self.shared.iter().map(|dir| path.starts_with(dir).then_some((dir.as_path(), 0)));
        // Longest-prefix wins, THEN root order: a vendored `local/lib/perl5`
        // nested inside the project root would otherwise be attributed to
        // whichever of the two roots came first, and the nested one is the
        // more specific fact.
        own.chain(shared)
            .enumerate()
            .filter_map(|(i, under)| under.map(|(dir, far)| (i, dir, far)))
            .min_by_key(|(i, dir, _)| (std::cmp::Reverse(dir.as_os_str().len()), *i))
            .map(|(i, _, far)| (i, far))
    }

    /// How many directories up from the asker's lead to one holding `dir`.
    fn steps_to(&self, dir: &std::path::Path) -> usize {
        self.near.iter().flat_map(|near| near.ancestors()).take_while(|up| !dir.starts_with(up)).count()
    }
}

/// A name-keyed origin's leaf→namespace table (`FileAnalysis::
/// leaf_namespace_pins`): what each unqualified class spelling in that
/// file means, and the file's own namespace as the default for a leaf it
/// neither declares nor imports.
#[derive(Debug, Default)]
pub struct UseMapPins {
    /// `leaf → Some(namespace)`; `None` = conflicting evidence, no claim.
    pub pins: std::collections::HashMap<String, Option<String>>,
    pub own_namespace: Option<String>,
    /// The leaves this file writes as class tokens.
    pub spelled: std::collections::HashSet<String>,
    /// Every namespace the file can NAME a given real leaf in — its pin
    /// first, then the namespaces of aliased imports of that leaf (`use
    /// Support\Collection as BaseCollection` beside its own `Collection`).
    /// Real-leaf lookups (a parent walk, a class-keyed candidate table)
    /// admit all of them; `namespace_of` still answers the bare spelling.
    pub visible: std::collections::HashMap<String, Vec<String>>,
    /// The origin's name spellings — what a qualified name given to this
    /// scope splits on. The scope carries its own rule; the lookup never
    /// asks which language it serves.
    pub names: NameSpellings,
}

impl UseMapPins {
    /// The namespace `leaf` means for this origin: its pin, else — for a
    /// leaf the file itself spells — its own namespace (PHP resolves an
    /// unqualified class name in the current namespace; there is no global
    /// fallback for classes). A leaf the file never writes gets no claim:
    /// its refs reach that class through some other class's dispatch, and
    /// the namespace the file lives in says nothing about it.
    pub(crate) fn namespace_of(&self, leaf: &str) -> Option<&str> {
        match self.pins.get(leaf) {
            Some(p) => p.as_deref(),
            None if self.spelled.contains(leaf) => self.own_namespace.as_deref(),
            None => None,
        }
    }
    /// A leaf the file explicitly named (a `use` row or its own class).
    fn pinned(&self, leaf: &str) -> bool {
        matches!(self.pins.get(leaf), Some(Some(_)))
    }
}

/// How an origin's language scopes cross-file visibility — the routing
/// fact `for_origin` consumes. Chosen at the call site from the registry,
/// never a language-name branch here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackVisibility {
    /// Not a pack: the host's search-path derivation (`use lib` ∪ @INC).
    Host,
    /// Include-path linkage (C/C++): a name is visible through the
    /// asker's `#include` closure.
    IncludePaths,
    /// Name-keyed pack (PHP/Python/R/CMake): imports name modules, not
    /// paths — there is no closure to scope by, and the host's @INC
    /// roots would rank every candidate invisible. Visibility is the
    /// origin's own use-map (`UseMap`), `Flat` when it carries none.
    NameKeyed,
}

impl VisibilityAxis {
    /// THE derivation of an origin's visibility rule. Call sites pass the
    /// origin and its index; none of them decides which model applies, so
    /// a new model reaches every projection by changing this one function.
    ///
    /// `visibility` is the routing fact for the origin's language — the
    /// caller reads it from the registry (`pack_visibility`) rather than
    /// this layer importing the driver.
    pub fn for_origin(
        origin: &FileAnalysis,
        self_path: Option<&std::path::Path>,
        index: &dyn CrossFileLookup,
        visibility: PackVisibility,
    ) -> Self {
        match visibility {
            PackVisibility::IncludePaths => return VisibilityAxis::IncludeClosure,
            PackVisibility::NameKeyed => {
                let pins = origin.use_map_pins();
                if pins.pins.is_empty() && pins.own_namespace.is_none() {
                    return VisibilityAxis::Flat;
                }
                return VisibilityAxis::UseMap(pins);
            }
            PackVisibility::Host => {}
        }
        let shared = index.search_roots();
        // The overwhelmingly common origin declares no `use lib`, and this
        // runs on every request path — so that case is an Arc clone with
        // ZERO filesystem calls. Only a file that actually names its own
        // roots pays to resolve them.
        let mut path = SearchPath { own: Vec::new(), shared, near: None };
        if !origin.lib_roots.is_empty() {
            let ws = index.workspace_root_path();
            let self_dir = self_path.and_then(|p| p.parent().map(|d| d.to_path_buf()));
            let from: Vec<std::path::PathBuf> = ws.iter().chain(&self_dir).cloned().collect();
            for folder in origin.lib_folders(ws.as_deref(), self_dir.as_deref()) {
                let root = match folder {
                    // An entry naming no directory drops out here; the dir
                    // test rejects a `use lib` pointing at a FILE.
                    LibFolder::At(dir) => match std::fs::canonicalize(dir) {
                        Ok(dir) if dir.is_dir() => OwnRoot::At(dir),
                        _ => continue,
                    },
                    LibFolder::Spelled(spelled) => {
                        path.near.clone_from(&self_dir);
                        OwnRoot::Spelled(PathShape::of(spelled), from.clone())
                    }
                };
                if !path.own.contains(&root) {
                    path.own.push(root);
                }
            }
        }
        // Roots unknown (no resolver has run yet): narrowing on an empty set
        // would answer "no such module" everywhere.
        if path.is_empty() { VisibilityAxis::Transparent } else { VisibilityAxis::SearchPath(path) }
    }

    /// The asker's rank for a candidate path: the least is most preferred,
    /// `None` means "not visible under this axis". `Transparent` ranks
    /// everything equally visible.
    fn rank(&self, path: &std::path::Path) -> Option<(usize, usize)> {
        match self {
            VisibilityAxis::Transparent
            | VisibilityAxis::Flat
            | VisibilityAxis::UseMap(_)
            | VisibilityAxis::IncludeClosure => Some((0, 0)),
            VisibilityAxis::SearchPath(roots) => roots.rank(path),
        }
    }
}

impl VisibilityAxis {
    /// Scope-less BY RULE: a name-keyed pack's axis (with or without
    /// pins) mints no closure gate and admits the full candidate table
    /// wherever a closure scope would degrade to agreement folds.
    fn name_keyed(&self) -> bool {
        matches!(self, VisibilityAxis::Flat | VisibilityAxis::UseMap(_))
    }
}

impl<'a> ScopedLookup<'a> {
    /// How sure it is that another file's `use` has brought `name` into the
    /// asker's `package` (`Program::importer`).
    pub fn importer(&self, package: &str, name: &str) -> Option<super::Importer> {
        self.program.as_ref()?.importer(package, name, self)
    }

    /// The scope `origin` resolves names through: its visibility axis
    /// (`VisibilityAxis::for_origin`, THE derivation) over `inner`. The only
    /// constructor — a scope can't be built with an axis its origin didn't
    /// derive (`for_identities` has no origin at all). `visibility` is the origin language's routing fact
    /// (`LanguageRegistry::pack_visibility`).
    pub fn for_origin(
        inner: &'a dyn CrossFileLookup,
        origin: &FileAnalysis,
        self_path: Option<&crate::util::canonical_path::CanonicalPath>,
        visibility: PackVisibility,
    ) -> Self {
        let axis = VisibilityAxis::for_origin(origin, self_path.map(|p| p.as_path()), inner, visibility);
        let program = match visibility {
            PackVisibility::Host | PackVisibility::NameKeyed => self_path.and_then(|p| inner.program_of(origin, p)),
            // An include closure is this axis's own reach.
            PackVisibility::IncludePaths => None,
        };
        Self::new(inner, origin, self_path, axis, program)
    }

    /// The scope a name-keyed language's identities are looked up in: no
    /// file asks, so no file's use-map ranks or narrows what a name means.
    /// Two built over one index answer alike.
    pub fn for_identities(inner: &'a dyn CrossFileLookup, names: &NameSpellings) -> Self {
        use std::hash::{Hash, Hasher};
        let mut h = std::hash::DefaultHasher::new();
        (inner.identity(), "identities", &names.namespace_sep).hash(&mut h);
        ScopedLookup {
            inner,
            visible: std::collections::HashSet::new(),
            self_path: None,
            axis: VisibilityAxis::UseMap(std::sync::Arc::new(UseMapPins { names: names.clone(), ..UseMapPins::default() })),
            program: None,
            root_package: None,
            identity: h.finish() as usize,
        }
    }

    /// Build the visibility set from a querying file's include closure plus its
    /// own path (a file always sees the classes it declares itself). The self
    /// path is canonical so it matches the candidates' `CachedModule.path`.
    fn new(
        inner: &'a dyn CrossFileLookup,
        origin: &FileAnalysis,
        self_path: Option<&crate::util::canonical_path::CanonicalPath>,
        axis: VisibilityAxis,
        program: Option<std::sync::Arc<dyn Program>>,
    ) -> Self {
        let mut visible: std::collections::HashSet<String> =
            origin.pack.include_closure.iter_strs().map(|a| a.as_ref().to_owned()).collect();
        let self_path = self_path.map(|p| {
            visible.insert(p.to_string_lossy().into_owned());
            p.to_path_buf()
        });
        let identity = {
            use std::hash::{Hash, Hasher};
            let mut h = std::hash::DefaultHasher::new();
            (inner.identity(), origin.instance.id(), &self_path).hash(&mut h);
            h.finish() as usize
        };
        ScopedLookup { inner, visible, self_path, axis, program, root_package: origin.names().root_package.clone(), identity }
    }
}

impl<'a> ScopedLookup<'a> {
    /// The files that share the asker's `main`.
    pub fn program(&self) -> Option<std::sync::Arc<dyn Program>> {
        self.program.clone()
    }

    /// Whether the asker is a module nothing in the project loads: which
    /// program its `main` belongs to can't be told. A script is its own.
    pub fn is_unloaded_module(&self) -> bool {
        let module = self.self_path.as_deref().is_some_and(crate::model::conventions::is_perl_module_file);
        module && self.program.as_ref().is_some_and(|p| !p.is_loaded())
    }

    /// The files of `package` the asker reads, copies of the module first,
    /// then those that only open it, by program.
    fn in_reading_order(&self, package: &str, files: Vec<std::sync::Arc<CachedModule>>) -> Vec<std::sync::Arc<CachedModule>> {
        let files = self.by_search_path(self.sharing(package, files));
        if files.len() < 2 {
            return files;
        }
        let (copies, openers) = files.into_iter().partition(|f| f.loads_as(package));
        Declarers { copies, openers: self.by_program(openers) }.into_files()
    }

    /// `files`, which fill `package`, narrowed to those whose `package` is
    /// the asker's: all of them unless it is `main`.
    fn sharing(&self, package: &str, mut files: Vec<std::sync::Arc<CachedModule>>) -> Vec<std::sync::Arc<CachedModule>> {
        if let Some(program) = self.program.as_ref().filter(|_| self.root_package.as_deref() == Some(package)) {
            files.retain(|f| program.runs(&f.path));
        }
        files
    }

    /// `files`, which each declare one name, by how many of the asker's
    /// programs run them, most first: a library runs under every page, and
    /// the two scripts that stub its functions out run the stubs. A rank and
    /// never a filter: what loads a file may be out of sight (an autoloader,
    /// a path put together at run time).
    fn nearest_first(&self, mut files: Vec<std::sync::Arc<CachedModule>>) -> Vec<std::sync::Arc<CachedModule>> {
        if let Some(program) = self.program.as_ref().filter(|_| files.len() > 1) {
            files.sort_by_cached_key(|f| std::cmp::Reverse(program.shared(&f.path)));
        }
        files
    }

    /// The candidates the asker's own @INC reaches, best-ranked root first.
    /// A candidate under NO root of the asker's is a file this file could
    /// not load — but dropping every candidate would answer "no such module"
    /// where the tier simply doesn't know the asker's roots, so when none
    /// ranks all of them stay.
    fn by_search_path(&self, cands: Vec<std::sync::Arc<CachedModule>>) -> Vec<std::sync::Arc<CachedModule>> {
        let ranks: Vec<Option<(usize, usize)>> = cands.iter().map(|c| self.axis.rank(&c.path)).collect();
        if ranks.iter().all(Option::is_none) {
            return cands;
        }
        let mut ranked: Vec<((usize, usize), std::sync::Arc<CachedModule>)> =
            ranks.into_iter().zip(cands).filter_map(|(r, c)| r.map(|r| (r, c))).collect();
        // Stable within a rank: the candidates arrive path-ordered and every
        // consumer's tie-break leans on that staying so.
        ranked.sort_by_key(|(r, _)| *r);
        ranked.into_iter().map(|(_, c)| c).collect()
    }

    /// The use-map candidate set for `name`, with the widening verdict.
    /// An IDENTITY (a qualified name) is exact: the declarations filed
    /// under it, else the same-leaf declarations whose namespace is its
    /// own; only when neither exists do the leaf's other declarations
    /// stand in, WIDENED. A bare leaf is a spelling: the origin's pins
    /// rank and filter the leaf's declarations as the file means them.
    fn use_map_candidates(
        &self,
        pins: &UseMapPins,
        name: &str,
        acquire: Acquire,
    ) -> (Vec<std::sync::Arc<CachedModule>>, CandidateVerdict) {
        if let (Some(ns), leaf) = split_qualified(name, &pins.names) {
            let exact = self.inner.def_candidates(name, acquire);
            if !exact.is_empty() {
                return (self.nearest_first(exact), CandidateVerdict::Exact);
            }
            let mut agree: Vec<std::sync::Arc<CachedModule>> = Vec::new();
            let mut rest: Vec<std::sync::Arc<CachedModule>> = Vec::new();
            for c in self.inner.leaf_def_candidates(leaf) {
                match self.inner.symbols_present(&c).declared_class_namespace(leaf) {
                    Some(d) if d == ns => agree.push(c),
                    _ => rest.push(c),
                }
            }
            if !agree.is_empty() {
                return (agree, CandidateVerdict::Exact);
            }
            if let Some((target, cands)) = self.member_declarations(name, &pins.names, acquire) {
                return (cands, CandidateVerdict::Member(target));
            }
            let verdict = if rest.is_empty() { CandidateVerdict::Exact } else { CandidateVerdict::Widened };
            return (rest, verdict);
        }
        let cands = self.nearest_first(self.inner.def_candidates(name, acquire));
        // One candidate has nothing to disambiguate; the table read
        // below rehydrates symbols, so only a genuinely ambiguous
        // leaf pays it.
        if cands.len() < 2 {
            return (cands, CandidateVerdict::Exact);
        }
                let want = pins.namespace_of(name);
                let visible = pins.visible.get(name);
                if want.is_none() && visible.is_none() {
                    return (cands, CandidateVerdict::Exact);
                }
                // A declaration under a namespace the file can NAME this leaf
                // in (its pin, or an aliased import of the same leaf) is a
                // class this file means; one under another namespace is a
                // stranger sharing the leaf. A pinned leaf keeps only those —
                // an empty answer is the honest one when the named class
                // isn't indexed. The own-namespace default is a RANK, not a
                // filter: the file made no claim, so the table stays whole
                // with its own namespace first.
                let pinned = pins.pinned(name);
                let rank = |ns: &str| -> Option<usize> {
                    if want == Some(ns) {
                        return Some(0);
                    }
                    visible.and_then(|v| v.iter().position(|x| x == ns)).map(|i| i + 1)
                };
                let mut agree: Vec<(usize, std::sync::Arc<CachedModule>)> = Vec::new();
                let mut rest: Vec<std::sync::Arc<CachedModule>> = Vec::new();
                for c in cands {
                    let declared = self.inner.symbols_present(&c).declared_class_namespace(name);
                    match declared.as_deref().and_then(rank) {
                        Some(r) => agree.push((r, c)),
                        None if declared.is_some() && pinned => {}
                        None => rest.push(c),
                    }
                }
                agree.sort_by_key(|(r, _)| *r);
                let mut out: Vec<std::sync::Arc<CachedModule>> =
                    agree.into_iter().map(|(_, c)| c).collect();
                out.extend(rest);
                (out, CandidateVerdict::Exact)
    }

    /// The declarations a module member names, and their identity: the
    /// member's chain followed (`flask.Response` → `flask.wrappers.Response`,
    /// itself a class) to the first identity something indexed declares. A
    /// module that binds every name of several is followed into each, one
    /// import's chain to its end before the next.
    fn member_declarations(
        &self,
        member: &str,
        names: &NameSpellings,
        acquire: Acquire,
    ) -> Option<(String, Vec<std::sync::Arc<CachedModule>>)> {
        const MAX_NAMES: usize = 64;
        let mut seen = std::collections::HashSet::new();
        let mut next = vec![member.to_string()];
        while let Some(at) = next.pop() {
            if seen.len() == MAX_NAMES {
                break;
            }
            if !seen.insert(at.clone()) {
                continue;
            }
            if at != member {
                let cands = self.inner.def_candidates(&at, acquire);
                if !cands.is_empty() {
                    return Some((at, cands));
                }
            }
            if let (Some(module), leaf) = split_qualified(&at, names) {
                next.extend(self.inner.module_member_targets(module, leaf, names).names.into_iter().rev());
            }
        }
        None
    }
}

/// How a candidate set answers the identity it was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CandidateVerdict {
    /// The identity's own declarations, or none.
    Exact,
    /// The asked identity is a module member: the candidates declare the
    /// identity it names, which every match against them uses.
    Member(String),
    /// Nothing indexed declares the identity: same-leaf classes of other
    /// namespaces stand in, each under its own identity.
    Widened,
}

impl CandidateVerdict {
    pub fn widened(&self) -> bool {
        matches!(self, CandidateVerdict::Widened)
    }

    /// The identity the candidates declare, for an `Exact` or `Member`
    /// answer to `asked`.
    pub fn identity<'a>(&'a self, asked: &'a str) -> &'a str {
        match self {
            CandidateVerdict::Member(target) => target,
            _ => asked,
        }
    }
}

impl<'a> CrossFileLookup for ScopedLookup<'a> {
    // The scope is its own lookup: what it answers turns on the asker's
    // visibility, so neither the memos keyed by identity nor a sweep's
    // verdicts (keyed by path, not by who asked) may be shared with the
    // index it wraps. The candidate walks run through the scope's own
    // candidates.
    fn identity(&self) -> usize {
        self.identity
    }
    fn ancestry_identity(&self, class: &str) -> usize {
        use std::hash::{Hash, Hasher};
        // An asker its own rule leaves out of sight reads parents no other
        // asker can.
        let sees_itself = self.self_path.as_deref().is_none_or(|p| self.axis.rank(p).is_some());
        let mut h = std::hash::DefaultHasher::new();
        self.inner.identity().hash(&mut h);
        match &self.axis {
            _ if !sees_itself => return self.identity,
            VisibilityAxis::Transparent | VisibilityAxis::Flat => {}
            VisibilityAxis::SearchPath(roots) => roots.hash(&mut h),
            // An identity is looked up the same way through any use-map; a
            // bare leaf means what the asking file says it does.
            VisibilityAxis::UseMap(pins) => match split_qualified(class, &pins.names) {
                (Some(_), _) => pins.names.sep().hash(&mut h),
                (None, _) => return self.identity,
            },
            VisibilityAxis::IncludeClosure => return self.identity,
        }
        h.finish() as usize
    }
    crate::model::file_analysis::lookup_defaults!(
        sweep_consult_answer,
        remember_sweep_consult,
        above_cached,
        from_any_thread,
    );
    // Facts about a file, the same whoever asks.
    fn stored_row(
        &self,
        path: &std::path::Path,
        stamp: u64,
        key: &crate::model::witnesses::solver::stored::StoredKey,
    ) -> Option<std::sync::Arc<crate::model::witnesses::solver::stored::StoredRow>> {
        self.inner.stored_row(path, stamp, key)
    }
    fn reserve_stored_row(&self, path: &std::path::Path, stamp: u64, key: &crate::model::witnesses::solver::stored::StoredKey) -> bool {
        self.inner.reserve_stored_row(path, stamp, key)
    }
    fn record_stored_row(
        &self,
        path: &std::path::Path,
        stamp: u64,
        key: &crate::model::witnesses::solver::stored::StoredKey,
        row: crate::model::witnesses::solver::stored::StoredRow,
    ) {
        self.inner.record_stored_row(path, stamp, key, row)
    }
    fn for_each_class_name(&self, f: &mut dyn FnMut(&str)) {
        self.inner.for_each_class_name(f)
    }
    fn for_each_filed_name(&self, f: &mut dyn FnMut(&str, NameTable, Option<FileRole>)) {
        self.inner.for_each_filed_name(f)
    }
    fn names_seen(&self) -> NamesSeen {
        self.inner.names_seen()
    }
    fn complete_module_names(&self, prefix: &str) -> Vec<(String, Option<FileRole>)> {
        self.inner.complete_module_names(prefix)
    }
    fn resolution_epoch(&self) -> u64 {
        self.inner.resolution_epoch()
    }
    fn callable_ends(&self, name: &str) -> Option<crate::model::witnesses::Ends> {
        self.inner.callable_ends(name)
    }
    fn callable_never_completes(&self, name: &str) -> bool {
        self.inner.callable_never_completes(name)
    }
    fn callable_declared(&self, name: &str) -> bool {
        self.inner.callable_declared(name)
    }
    fn member_ends(&self, class: &str, name: &str) -> MemberEnds {
        self.inner.member_ends(class, name)
    }
    fn file_role(&self, path: &crate::util::canonical_path::CanonicalPath) -> Option<FileRole> {
        self.inner.file_role(path)
    }
    fn get_cached(&self, module_name: &str, acquire: Acquire) -> Option<std::sync::Arc<CachedModule>> {
        // A search-path origin's winner is PER-ASKER: the same name means
        // whichever provider this file's own @INC reaches first. Falling
        // back to the global slot keeps a name with no ranked candidate
        // answering exactly as before.
        if matches!(self.axis, VisibilityAxis::SearchPath(_) | VisibilityAxis::UseMap(_)) {
            if let Some(best) = self.visible_def_candidates(module_name, acquire).into_iter().next() {
                return Some(best);
            }
        }
        self.inner.get_cached_scoped(module_name, &self.visible, acquire)
    }
    fn get_cached_scoped(
        &self,
        module_name: &str,
        _visible: &std::collections::HashSet<String>,
        acquire: Acquire,
    ) -> Option<std::sync::Arc<CachedModule>> {
        self.get_cached(module_name, acquire)
    }
    fn search_roots(&self) -> std::sync::Arc<Vec<std::path::PathBuf>> {
        self.inner.search_roots()
    }
    fn workspace_root_path(&self) -> Option<std::path::PathBuf> {
        self.inner.workspace_root_path()
    }
    fn def_candidates(&self, name: &str, acquire: Acquire) -> Vec<std::sync::Arc<CachedModule>> {
        // Unscoped by design: consumers of the full candidate table weigh
        // definition-ness themselves, and a definition legitimately lives
        // OUTSIDE the querying file's closure (a `.c` body nobody includes).
        self.inner.def_candidates(name, acquire)
    }
    fn def_candidates_split(&self, name: &str, acquire: Acquire) -> SplitCandidates {
        self.inner.def_candidates_split(name, acquire)
    }
    fn declaring_files(&self, package: &str, name: &str) -> Vec<std::sync::Arc<CachedModule>> {
        self.in_reading_order(package, self.inner.declaring_files(package, name))
    }
    fn bodiless_files(&self, package: &str, name: &str) -> Vec<std::sync::Arc<CachedModule>> {
        self.in_reading_order(package, self.inner.bodiless_files(package, name))
    }
    fn looked_for_in_vain(&self, module: &str) -> bool {
        self.inner.looked_for_in_vain(module)
    }
    fn files_computing_subs(&self, package: &str) -> Vec<std::sync::Arc<CachedModule>> {
        let mut files = self.sharing(package, self.inner.files_computing_subs(package));
        // The asker reads itself.
        files.retain(|f| Some(f.path.as_path()) != self.self_path.as_deref());
        files
    }
    fn unplaced_installs(&self, name: &str) -> Vec<NamedClasses> {
        self.inner.unplaced_installs(name)
    }
    fn project_file_at(&self, module: &str) -> bool {
        self.inner.project_file_at(module)
    }
    fn exports_of(&self, module: &str) -> Option<std::sync::Arc<super::ModuleExports>> {
        let mine = self.visible_def_candidates(module, Acquire::Land);
        if mine.is_empty() {
            return None;
        }
        // The index remembers the answer over every file of the module; an
        // asker that sees only some of them has an answer of its own.
        if mine.len() == self.inner.visible_def_candidates(module, Acquire::Land).len() {
            return self.inner.exports_of(module);
        }
        Some(std::sync::Arc::new(super::ModuleExports::of(module, &mine, self)))
    }
    fn program_of(&self, origin: &FileAnalysis, path: &crate::util::canonical_path::CanonicalPath) -> Option<std::sync::Arc<dyn Program>> {
        self.inner.program_of(origin, path)
    }
    fn imported_elsewhere(&self, package: &str, name: &str) -> Option<super::SharedImport> {
        // The program leaves the asker's own file out: what the index holds
        // of it may be older than what the asker reads.
        match &self.program {
            Some(program) => program.imported_elsewhere(package, name, self).or_else(|| imported_by_installed(self, package, name)),
            None => self.inner.imported_elsewhere(package, name),
        }
    }
    fn leaf_def_candidates(&self, leaf: &str) -> Vec<std::sync::Arc<CachedModule>> {
        self.inner.leaf_def_candidates(leaf)
    }
    fn module_member_targets(&self, module: &str, leaf: &str, names: &NameSpellings) -> MemberNames {
        self.inner.module_member_targets(module, leaf, names)
    }
    /// A class whose short name alone is the asked one's stands in for it and
    /// declares nothing of it.
    fn holds_class(&self, name: &str, acquire: Acquire) -> bool {
        match self.visible_def_candidates_widening(name, acquire) {
            (_, CandidateVerdict::Widened) => false,
            (found, _) => !found.is_empty() || self.inner.holds_class(name, acquire),
        }
    }
    fn visible_def_candidates_widening(
        &self,
        name: &str,
        acquire: Acquire,
    ) -> (Vec<std::sync::Arc<CachedModule>>, CandidateVerdict) {
        match &self.axis {
            VisibilityAxis::UseMap(pins) => self.use_map_candidates(pins, name, acquire),
            _ => (self.visible_def_candidates(name, acquire), CandidateVerdict::Exact),
        }
    }
    fn visible_def_candidates(&self, name: &str, acquire: Acquire) -> Vec<std::sync::Arc<CachedModule>> {
        match &self.axis {
            VisibilityAxis::Flat => self.nearest_first(self.inner.def_candidates(name, acquire)),
            VisibilityAxis::UseMap(pins) => self.use_map_candidates(pins, name, acquire).0,
            VisibilityAxis::IncludeClosure => {
                // Flat linkage: keep candidates CONNECTED to the asker —
                // visible in its include closure, or including the asker
                // back (a `.c` body defining what the asker's own header
                // declares) — the same connectivity rule
                // `member_def_location` applies. None connected ⇒ the
                // scope-ranked winner, so an indirect resolution never
                // regresses.
                let self_str = self
                    .self_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned());
                let mut out: Vec<std::sync::Arc<CachedModule>> = self
                    .inner
                    .def_candidates(name, acquire)
                    .into_iter()
                    .filter(|c| {
                        let p = c.path.to_string_lossy();
                        self.visible.contains(p.as_ref())
                            || self_str
                                .as_ref()
                                .is_some_and(|sp| c.analysis.pack.include_closure.contains(sp))
                    })
                    .collect();
                if out.is_empty() {
                    out.extend(self.get_cached(name, acquire));
                }
                out
            }
            // The asker's own @INC picks among the module's copies; what
            // only opens the package follows them.
            VisibilityAxis::Transparent | VisibilityAxis::SearchPath(_) => self.visible_declarers(name, acquire).into_files(),
        }
    }
    fn visible_declarers(&self, name: &str, acquire: Acquire) -> Declarers {
        if matches!(self.axis, VisibilityAxis::Flat | VisibilityAxis::UseMap(_) | VisibilityAxis::IncludeClosure) {
            return Declarers { copies: self.visible_def_candidates(name, acquire), openers: Vec::new() };
        }
        let (copies, openers) = self.inner.def_candidates_split(name, acquire);
        Declarers {
            copies: self.by_search_path(self.sharing(name, copies)),
            openers: self.by_program(self.by_search_path(self.sharing(name, openers))),
        }
    }
    fn by_program(&self, files: Vec<std::sync::Arc<CachedModule>>) -> Vec<Vec<std::sync::Arc<CachedModule>>> {
        match &self.program {
            Some(program) if !files.is_empty() => {
                let (near, far) = files.into_iter().partition(|f| program.runs(&f.path));
                vec![near, far]
            }
            _ => vec![files],
        }
    }
    // The scope's own file runs in the program its text says now.
    fn always_runs_one_of(&self, asker: &std::path::Path, files: &[std::sync::Arc<CachedModule>], unseen: Unseen) -> bool {
        match &self.program {
            Some(program) if self.self_path.as_deref() == Some(asker) => program.always_runs_one_of(files, unseen),
            _ => self.inner.always_runs_one_of(asker, files, unseen),
        }
    }
    fn programs_of(&self, asker: &std::path::Path) -> Option<u64> {
        match &self.program {
            Some(program) if self.self_path.as_deref() == Some(asker) => program.number(),
            _ => self.inner.programs_of(asker),
        }
    }
    fn bag_present(
        &self,
        cached: &std::sync::Arc<CachedModule>,
    ) -> std::sync::Arc<FileAnalysis> {
        // MUST delegate: the inner pack index owns the `PackBagCache`. Without
        // this, cpp cross-file type queries (which thread a `ScopedLookup`)
        // hit the trait default and read the evicted bag — silent Slice-2
        // type regressions while goto/refs stay green.
        self.inner.bag_present(cached)
    }
    fn enriched_present(
        &self,
        cached: &std::sync::Arc<CachedModule>,
    ) -> std::sync::Arc<FileAnalysis> {
        // Same delegation rule as `bag_present` — the inner index owns the
        // enrichment overlay.
        self.inner.enriched_present(cached)
    }
    fn serves_enriched(&self) -> bool {
        self.inner.serves_enriched()
    }
    fn whole_present(
        &self,
        cached: &std::sync::Arc<CachedModule>,
    ) -> std::sync::Arc<FileAnalysis> {
        // Same delegation rule as `bag_present` — the inner index owns the LRU.
        self.inner.whole_present(cached)
    }
    fn symbols_present(
        &self,
        cached: &std::sync::Arc<CachedModule>,
    ) -> std::sync::Arc<FileAnalysis> {
        // Same delegation rule as `bag_present` — the inner index owns the
        // residency answer (the default would re-route to OUR whole_present,
        // losing the symbols-resident fast path).
        self.inner.symbols_present(cached)
    }
    fn refs_present(
        &self,
        cached: &std::sync::Arc<CachedModule>,
    ) -> std::sync::Arc<FileAnalysis> {
        // Same delegation rule as `symbols_present`.
        self.inner.refs_present(cached)
    }
    fn candidate_may_declare(
        &self,
        cached: &std::sync::Arc<CachedModule>,
        name: &str,
        class: &str,
    ) -> bool {
        // Same delegation rule as `symbols_present` — the inner index owns
        // the row store; the default would fail open and lose the skip.
        self.inner.candidate_may_declare(cached, name, class)
    }
    fn candidate_bag_may_answer(
        &self,
        cached: &std::sync::Arc<CachedModule>,
        name: &str,
        class: &str,
        attributed: bool,
    ) -> bool {
        // Same delegation rule as `candidate_may_declare` — the default
        // would fail open and silently disarm the consult pre-filter on
        // every scoped (pack) sweep.
        self.inner.candidate_bag_may_answer(cached, name, class, attributed)
    }
    fn ref_candidate_paths(&self, keys: &[String]) -> Vec<crate::util::canonical_path::CanonicalPath> {
        // Unscoped by design, like `def_candidates`: the backward walk applies
        // its own per-file closure gate; pre-narrowing here would hide sites
        // in files the textual-inclusion extension admits.
        self.inner.ref_candidate_paths(keys)
    }
    fn ref_indexed_paths(&self) -> std::collections::HashSet<crate::util::canonical_path::CanonicalPath> {
        self.inner.ref_indexed_paths()
    }
    fn with_callers(&self, name: &str, read: &mut super::ReadCallers) {
        self.inner.with_callers(name, read)
    }
    fn cached_by_path(
        &self,
        path: &crate::util::canonical_path::CanonicalPath,
    ) -> Option<std::sync::Arc<CachedModule>> {
        self.inner.cached_by_path(path)
    }
    fn file_of_source(&self, source: crate::model::witnesses::SourceMark) -> Option<Wrote<'_>> {
        self.inner.file_of_source(source)
    }
    // `above_cached` deliberately NOT delegated: the provided default
    // unions over THIS decorator's `visible_def_candidates`, so the scope
    // (pack closure narrowing) applies to the parent relation too.
    fn modules_with_symbol(&self, name: &str) -> Vec<String> {
        self.inner.modules_with_symbol(name)
    }
    fn module_has_symbol(&self, name: &str, module: &str) -> bool {
        self.inner.module_has_symbol(name, module)
    }
    fn find_exporters(&self, func_name: &str) -> Vec<String> {
        self.inner.find_exporters(func_name)
    }
    fn module_path_cached(&self, module_name: &str) -> Option<crate::util::canonical_path::CanonicalPath> {
        // Scope-aware: the path must name the same candidate the scoped
        // `get_cached` answers with, or a consumer that pairs this path with a
        // scoped range splices two different files (wrong file at a
        // nonexistent position). Fall back to the raw path map only when no
        // analysis is cached at all.
        self.get_cached(module_name, Acquire::Land).map(|c| c.path.clone())
            .or_else(|| self.inner.module_path_cached(module_name))
    }
    fn include_scope(
        &self,
    ) -> Option<(&std::path::Path, &std::collections::HashSet<String>)> {
        // Only a language that includes files has a closure to gate by. Any
        // other origin's would hold itself alone, and a gate built on it
        // drops every use in another file.
        if !matches!(self.axis, VisibilityAxis::IncludeClosure) {
            return None;
        }
        self.self_path.as_deref().map(|p| (p, &self.visible))
    }
    fn flat_scope(&self) -> bool {
        self.axis.name_keyed()
    }
    fn is_scoped(&self) -> bool {
        true
    }
    fn for_each_cached(&self, f: &mut dyn FnMut(&str, &std::sync::Arc<CachedModule>)) {
        self.inner.for_each_cached(f)
    }
    fn for_each_cached_file(&self, f: &mut dyn FnMut(&std::sync::Arc<CachedModule>)) {
        self.inner.for_each_cached_file(f)
    }
    fn for_each_workspace_file(&self, f: &mut dyn FnMut(&std::sync::Arc<CachedModule>)) {
        self.inner.for_each_workspace_file(f)
    }
    fn for_each_entity_bridged_to(
        &self,
        class_name: &str,
        f: &mut dyn FnMut(
            &str,
            &std::sync::Arc<CachedModule>,
            &Symbol,
        ) -> std::ops::ControlFlow<()>,
    ) {
        self.inner.for_each_entity_bridged_to(class_name, f)
    }
    fn for_each_handler_bridged_to(
        &self,
        class_name: &str,
        f: &mut dyn FnMut(
            &str,
            &std::sync::Arc<CachedModule>,
            &Symbol,
        ) -> std::ops::ControlFlow<()>,
    ) {
        self.inner.for_each_handler_bridged_to(class_name, f)
    }
    fn for_each_entity_bridged_to_named(
        &self,
        class_name: &str,
        name: &str,
        f: &mut dyn FnMut(
            &str,
            &std::sync::Arc<CachedModule>,
            &Symbol,
        ) -> std::ops::ControlFlow<()>,
    ) {
        // Same delegation rule as the unnamed walk — the inner index owns
        // the row store the name pre-filter reads.
        self.inner.for_each_entity_bridged_to_named(class_name, name, f)
    }
    fn direct_children_of(&self, class: &str) -> Vec<String> {
        self.inner.direct_children_of(class)
    }
    fn direct_specializations_of(&self, primary: &str) -> Vec<(String, String)> {
        self.inner.direct_specializations_of(primary)
    }
    fn includers_of(&self, header: &str) -> Vec<std::sync::Arc<CachedModule>> {
        self.inner.includers_of(header)
    }
    fn for_each_loader_shape(&self, f: &mut dyn FnMut(&str, &ConfigSlot, &InferredType)) {
        self.inner.for_each_loader_shape(f)
    }
    fn visible_defs_with_prefix(
        &self,
        prefix: &str,
        visible: &std::collections::HashSet<String>,
    ) -> Vec<(String, std::sync::Arc<CachedModule>)> {
        self.inner.visible_defs_with_prefix(prefix, visible)
    }
}

/// A declaration a call lands on across files, and the identity it is filed
/// under.
#[derive(Debug, Clone)]
pub struct CalleeDecl {
    pub at: Declared,
    pub identity: String,
}

/// What a free name may be, as the files an index holds declare it.
#[derive(Debug, Default)]
pub struct FreeNameFiles {
    /// The files, by the identity they declare it under: the name's own, or
    /// the ones a module's import binds it to, in the order they are written.
    pub found: Vec<(String, Vec<std::sync::Arc<CachedModule>>)>,
    /// A module binds the name on a path of a branch (`MemberNames::any`), so
    /// what is found, even one, is not known to be what a run has.
    pub maybe: bool,
}

/// The files that may declare what the free name `identity` names.
pub fn free_name_files(index: &dyn CrossFileLookup, identity: &str, names: &NameSpellings) -> FreeNameFiles {
    const MAX_NAMES: usize = 64;
    fn walk(
        index: &dyn CrossFileLookup,
        at: &str,
        names: &NameSpellings,
        seen: &mut std::collections::HashSet<String>,
        out: &mut FreeNameFiles,
    ) {
        if seen.len() == MAX_NAMES || !seen.insert(at.to_string()) {
            return;
        }
        let before = out.found.len();
        let may = match split_qualified(at, names) {
            (Some(module), leaf) => index.module_member_targets(module, leaf, names),
            _ => MemberNames::default(),
        };
        out.maybe |= may.any;
        let own = |out: &mut FreeNameFiles| {
            if let (files, CandidateVerdict::Exact) = index.visible_def_candidates_widening(at, Acquire::Land) {
                if !files.is_empty() {
                    out.found.push((at.to_string(), files));
                }
            }
        };
        if !may.any {
            own(out);
        }
        for name in &may.names {
            if !may.any && out.found.len() > before {
                return;
            }
            walk(index, name, names, seen, out);
        }
        if may.any {
            own(out);
        }
    }
    let mut out = FreeNameFiles::default();
    walk(index, identity, names, &mut std::collections::HashSet::new(), &mut out);
    out
}

/// Where the free name a reference names (`FileAnalysis::free_name_identities`)
/// is declared across files, in `table` — a call's function, a constant
/// read's constant — with the widening verdict: the declarations of the
/// first of its identities anything `index` holds declares — so a bare
/// name reaches its namespace's before the global one — else, in a use-map
/// language, every one of the table sharing its leaf, stamped widened, as
/// a class identity nothing indexed declares widens
/// (`ScopedLookup::use_map_candidates`): the over-approximation dirty code
/// wants, said out loud by the caller. A language whose imports state the
/// module never widens (`FreeNameLookup::widens`).
pub fn callee_declarations(
    index: &dyn CrossFileLookup,
    table: NameTable,
    identities: &[String],
    names: &NameSpellings,
    lookup: crate::model::conventions::FreeNameLookup,
) -> (Vec<CalleeDecl>, bool) {
    let declared_in = |c: std::sync::Arc<CachedModule>, matches: &dyn Fn(&std::sync::Arc<CachedModule>, &FileAnalysis) -> Option<(Declared, String)>| {
        let fa = index.symbols_present(&c);
        matches(&c, &fa).map(|(at, identity)| CalleeDecl { at, identity })
    };
    for identity in identities {
        let found: Vec<CalleeDecl> = free_name_files(index, identity, names)
            .found
            .into_iter()
            .flat_map(|(identity, files)| files.into_iter().map(move |c| (identity.clone(), c)))
            .filter_map(|(identity, c)| {
                declared_in(c, &|c, fa| fa.declared_free_name(table, &identity).map(|s| (Declared::new(c, fa, s), identity.clone())))
            })
            .collect();
        if !found.is_empty() {
            return (found, false);
        }
    }
    let (Some(first), Some(_)) = (identities.first(), names.use_map_sep().filter(|_| lookup.widens())) else {
        return (Vec::new(), false);
    };
    let leaf = name_match_key(first, names);
    let mut seen: std::collections::HashSet<std::path::PathBuf> = std::collections::HashSet::new();
    let widened: Vec<CalleeDecl> = index
        .leaf_def_candidates(&leaf)
        .into_iter()
        .chain(index.def_candidates(&leaf, Acquire::Land))
        .filter(|c| seen.insert(c.path.to_path_buf()))
        .filter_map(|c| {
            declared_in(c, &|c, fa| {
                fa.symbols()
                    .named(&leaf)
                    .filter(|s| table.widens_to(s))
                    .map(|s| (Declared::new(c, fa, s), fa.linkage_identity(s).into_owned()))
                    .find(|(_, identity)| !identities.contains(identity))
            })
        })
        .collect();
    let stood_in = !widened.is_empty();
    (widened, stood_in)
}

/// What only a newer version of a language than the project's declares: code
/// that names it runs on both, and asks which one it is on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LaterNames {
    pub names: Vec<(String, NameTable)>,
    /// Methods of the classes it has, or has later: the class, and the name.
    pub methods: Vec<(String, String)>,
}

/// Which names an index can list, so that one it lacks is known to be
/// missing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamesSeen {
    /// Those the language itself declares, where they are: what only a newer
    /// version of it than the project's has.
    pub language: Option<std::sync::Arc<LaterNames>>,
    /// Those of every package the project asks for.
    pub installed: bool,
}

/// The names that share a leaf.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Namesakes {
    #[default]
    None,
    One(String),
    Several,
}

/// A reference no declaration answers, and the names it may denote.
pub(super) struct Missing<'a> {
    pub(super) r: &'a Ref,
    pub(super) table: NameTable,
    pub(super) named: Vec<String>,
}

/// A reference to a name nothing indexed declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndeclaredRef {
    pub span: Span,
    /// The table it is looked up in.
    pub table: NameTable,
    /// The identity the file names.
    pub named: String,
    /// The same-leaf one that resolution answers with instead (widening).
    pub stands_in: Option<String>,
    /// With none, those of the same name in other namespaces.
    pub namesakes: Namesakes,
    /// Only a comment names it.
    pub in_comment: bool,
    /// It is a name of the global namespace.
    pub global: bool,
}

/// A same-leaf class standing in for `identity` in a file `index` holds.
#[derive(Debug, Clone)]
pub struct WidenedStandIn {
    pub path: crate::util::canonical_path::CanonicalPath,
    pub span: Span,
    pub class: String,
}

/// The classes that stand in for `identity` when `index` widens it — the
/// same-leaf declarations of other namespaces, in candidate order — and
/// none when anything indexed declares the identity or the scope does not
/// widen. One reader of the widening verdict for every class-shaped
/// projection (goto-def's last lane, the diagnostic).
pub fn widened_class_stand_ins(
    index: &dyn CrossFileLookup,
    identity: &str,
    names: &NameSpellings,
) -> Vec<WidenedStandIn> {
    let (cands, verdict) = index.visible_def_candidates_widening(identity, Acquire::Land);
    if !verdict.widened() {
        return Vec::new();
    }
    let leaf = name_match_key(identity, names);
    cands
        .iter()
        .filter_map(|c| {
            let fa = index.symbols_present(c);
            let sym = fa.declared_class_with_leaf(&leaf)?;
            Some(WidenedStandIn { path: c.path.clone(), span: sym.selection_span, class: sym.name.clone() })
        })
        .collect()
}
