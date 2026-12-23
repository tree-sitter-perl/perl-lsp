//! FileAnalysis: single-pass scope graph for Perl source files.
//!
//! Built once per parse/reparse via `builder::build()`. Every LSP query
//! becomes a lookup against these tables instead of a tree walk.
//!
//! Designed to compose into a project index: `HashMap<PathBuf, FileAnalysis>`.

use std::collections::{HashMap, HashSet};
use serde::{Deserialize, Serialize};
use tree_sitter::Point;


mod cross_file;
pub use cross_file::*;
mod use_map;
pub use use_map::*;
mod core_types;
pub use core_types::*;
mod ref_table;
pub use ref_table::*;
mod symbol_table;
pub use symbol_table::*;
mod pack_facts;
pub use pack_facts::*;
mod plugin_facts;
pub use plugin_facts::*;
mod types;
mod list_reads;
pub use list_reads::{ListOp, COMPUTED_SLOTS};
mod recursion;
mod solver_lower;
mod solver_rules;
pub use solver_rules::SOLVER_RULES;
pub use solver_lower::{projection_step, write_hop as solver_write_hop};
pub use crate::solver::value::lower::{opaque_text, printed_size, Const as SolverConst, Unlowered};
pub type KTerm = crate::solver::value::lower::KTerm<EngineKinds>;
pub type Keyer<'a> = crate::solver::value::lower::Keyer<'a, EngineKinds>;
pub type Lower<'s> = crate::solver::value::lower::Lower<'s, EngineKinds>;
pub type DefNameOf<'a> = crate::solver::value::readback::DefNameOf<'a, EngineKinds>;
pub use recursion::{asked_unsolved, asked_unsolved_at, close_pass, close_passes, pass_ends, round_begins, round_opaque, DeclSite, DefName, Naming, RecName, Recursion};
pub use types::*;
pub use crate::solver::order::{Subsumption, TypeOrder, Unordered};
pub use crate::solver::value::questions::receivers::{object_of, ClassTable, ReceiverClasses};
mod dispatch;
pub use dispatch::*;
mod imports;
pub use imports::*;
mod outline;
pub use outline::*;
mod lifecycle;
pub use lifecycle::*;
mod surface_feed;
pub use surface_feed::*;
mod ancestry;
pub use ancestry::*;
mod deferral;
pub use deferral::*;
mod place;
pub use place::*;
pub(crate) mod control;
pub use control::*;
mod queries;
pub use queries::{hint_in, vivify_dies_in};
mod child_contracts;
pub use child_contracts::*;
mod enrichment;
mod class_queries;
mod edge_systems;
mod cursor_queries;
mod invocants;
pub use invocants::DispatchTarget;
pub(crate) use invocants::dbic_row_class;
mod hover;
mod type_hints;
pub use type_hints::ReturnRelation;
pub(crate) use hover::markdown_prose;
mod sym_index;
mod completion;
mod callee;
pub use callee::*;
mod key_owners;
pub use key_owners::KeyOwners;
pub(crate) use key_owners::{KeyOwnersEntry, KeyOwnersQuestion};
pub use completion::*;
mod shown;
pub use shown::*;
mod equiv_dump;

// ---- FileAnalysis ----

// `Clone` supports `Arc::make_mut` copy-on-write on `Document::analysis`:
// diagnostics enrichment mutates through the Arc, cloning only when a request
// handler is concurrently reading a snapshot (the deadlock-avoidance path).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileAnalysis {
    // Core tables
    pub scopes: Vec<Scope>,
    /// The symbol axis: every declaration, the name/scope indices over
    /// them, their eviction flag and their enrichment baseline. Read
    /// through `symbols()` and the delegating query methods.
    symbols: SymbolTable,
    /// The reference axis: every ref, the indices over them, their
    /// eviction flag and their enrichment baseline. Read through
    /// `refs()` and the delegating query methods.
    refs: RefTable,
    pub fold_ranges: Vec<FoldRange>,
    /// The regions the parser could not read (its outermost error nodes),
    /// in source order. What is found inside one is salvage: it resolves
    /// and navigates, and nothing there is reported as a mistake
    /// (`unreadable_at`, `docs/adr/error-recovery.md`).
    #[serde(default)]
    pub unreadable: Vec<Span>,
    pub imports: ImportTable,
    pub call_bindings: Vec<CallBinding>,

    /// The namespace lane: which namespace is in force over each range of
    /// the file (`namespace_at`) — Perl's packages, PHP's namespace
    /// sections, a Python module's file. In Perl the namespace is also the
    /// class its code belongs to; whether `package_at` reads it is the
    /// language's `NameSpellings::enclosing_class`.
    #[serde(default)]
    pub namespace_ranges: Vec<NamespaceRange>,

    /// Everything a pack driver recorded that Perl has no analog for —
    /// macros, the include graph, template parameters, move tracking.
    /// Empty for a Perl analysis.
    #[serde(default)]
    pub pack: PackFacts,

    /// Everything the plugin registry contributed — declared namespaces,
    /// loader facts, emitted diagnostics, deferred emissions, app-surface
    /// consumers.
    #[serde(default)]
    pub plugin: PluginFacts,

    /// Everything this file records about each of its packages, one entry
    /// per package name. Ancestry, the plugin trigger view, the framework
    /// fold and the role lanes all read the same entry, so a per-package
    /// join is a single lookup.
    #[serde(default)]
    pub packages: HashMap<String, PackageFacts>,

    /// Exported function names from `@EXPORT = ...` assignments.
    pub export: Vec<String>,
    /// Exported function names from `@EXPORT_OK = ...` assignments.
    pub export_ok: Vec<String>,
    /// `%EXPORT_TAGS` membership — tag name (no `:`/`-` prefix) → member subs.
    /// Feeds the consumer-side `:tag` selector expansion (`ExportSurface`).
    /// `:DEFAULT` is synthesized from `export` at query time, not stored.
    #[serde(default)]
    pub export_tags: HashMap<String, Vec<String>>,

    /// Re-export edges: other modules whose export surface this module folds
    /// into its own. Three statically-recognized idioms mint these (see
    /// `docs/adr/reexport-surface.md`): a static `@Other::EXPORT` element in an
    /// `@EXPORT` assignment, a loop-push over a statically-resolvable module
    /// list (`push @EXPORT, @{"${m}::EXPORT"}`), and a declarative `also => [...]`
    /// in `setup_import_methods`. `ExportSurface` walks these transitively at
    /// query time (cross-file, seen-set bounded) — the closure is NOT baked here
    /// (depth stays a query-time edge property, mirroring the inheritance
    /// edge-walk). Runtime `import`-delegation is deliberately unmodeled.
    #[serde(default)]
    pub reexport_modules: Vec<String>,

    /// Search-path roots this file prepends to `@INC` — the literal
    /// arguments of its `use lib` lines, AS WRITTEN. THE per-asker half of
    /// module visibility: `t/lib` for a test, `lib` for the app, a vendored
    /// `local/lib/perl5`. Stored unresolved because the analysis must stay
    /// location-independent to ride the cache; relative entries resolve
    /// against the workspace root and the file's own directory at query
    /// time, and an entry that names no directory (an interpolated
    /// `"$FindBin::Bin/../lib"`) drops out THERE. Nothing is filtered here:
    /// a text test for "looks interpolated" would be a guess, while
    /// "resolves to a real directory" is the question that actually matters.
    #[serde(default)]
    pub lib_roots: Vec<String>,

    /// The file this is the analysis of, when it was built from one
    /// (`set_origin`): what a recursion closed in this file's bag names its
    /// declarations in (`DeclSite`). A query never reads it to decide
    /// anything.
    #[serde(default)]
    origin: Option<std::path::PathBuf>,

    /// Every class or package identity this file's references name that it
    /// does not declare itself, sorted. Minted once in `new` from the refs:
    /// the refs are an evicted axis, and the dependency tier's demand
    /// (`used_identities`) is read off stripped copies and warm stubs.
    #[serde(default)]
    pub referenced_identities: Vec<String>,

    /// Per-symbol provenance for return types. Populated for plugin
    /// `overrides()` and for reducer-driven folds over the witness bag.
    /// Missing entry == `TypeProvenance::Inferred`.
    /// Read-only debugging aid: features like hover/completion don't
    /// branch on it; it exists so `--dump-package` and a future
    /// inspector can answer "why does the LSP think this returns X?"
    /// without re-running the build.
    #[serde(default)]
    pub type_provenance: HashMap<SymbolId, TypeProvenance>,

    /// The witness bag. Canonical store for type facts:
    /// every Variable type, Symbol/Member return type, branch
    /// arm Edge, hash-key observation. `inferred_type_via_bag` reads
    /// here. The builder pushes directly via `push_type_constraint`
    /// (Variable witnesses with TC shape) and per-attachment emit
    /// helpers; cache blobs round-trip the bag in full.
    #[serde(default)]
    pub witnesses: crate::model::witnesses::WitnessBag,

    /// Slice-2 residency flag: the resident pack-index copy of a workspace
    /// file has its witness bag evicted once persisted
    /// (`docs/adr/memory-slice-2-lru.md`). Set by
    /// `evict_witness_bag`, `#[serde(skip)]` so the on-disk blob (which keeps
    /// the FULL bag) always deserializes with the flag `false` — a rehydrated
    /// analysis is bag-present and indistinguishable from a never-evicted one.
    /// Consumers reading a foreign bag rehydrate through `CrossFileLookup::
    /// bag_present` when this is set; the empty bag is "evicted", not "no facts".
    #[serde(skip, default)]
    bag_evicted: bool,

    /// This copy's identity — what the session's receiver memo keys on.
    #[serde(skip, default)]
    pub(crate) instance: AnalysisInstance,

    /// Witness-bag baseline — `enrich_imported_types_with_keys`
    /// truncates back to this length before re-deriving so repeat
    /// calls stay idempotent.
    #[serde(default)]
    base_witness_count: usize,

    /// The content fingerprint of the sealed bag (`base_witness_count`
    /// witnesses): what a stored row of this file is stamped with. Sealed
    /// with the baseline, so enrichment never moves it; `None` on an
    /// analysis no build sealed, which keeps no rows.
    #[serde(default)]
    equations_stamp: Option<u64>,

    /// Build-time dispatch candidates, each gated on its receiver's class.
    /// The builder records one per call matching a plugin `DispatchVerb`,
    /// ungated and per-file; the gate (`isa target_class`) is checked at
    /// QUERY time by `applicable_dispatches` (cross-file receiver isa), so
    /// candidates in non-open files surface the same as open ones. The
    /// `ReceiverGated` wrapper makes the inner handler payload unreadable
    /// without that check. See `docs/adr/receiver-gated-dispatch.md`.
    #[serde(default)]
    pub provisional_dispatches: Vec<ProvisionalDispatch>,

    /// Guard conditions recognized by the narrowing engine, recorded for the
    /// redundant/contradictory-guard diagnostics (D3/D4). Open-doc only in
    /// practice (we don't diagnose deps), but rides the cache blob like every
    /// other field.
    #[serde(default)]
    pub guard_sites: Vec<GuardSite>,

    /// Arrow-deref receivers for `$x->[i]` / `$x->()` — the forms with no
    /// typed ref. `deref_receiver_sites` merges these with the method-call /
    /// hash-deref refs so the deref diagnostics cover every arrow form.
    #[serde(default)]
    pub arrow_deref_sites: Vec<ArrowDerefSite>,

    #[serde(default)]
    pub attr_projections: Vec<AttrProjection>,

    /// Variables (by declaring symbol) reassigned after declaration
    /// (`$v = …` with the
    /// variable itself as assignment target — element writes are NOT
    /// reassignment, they're modeled as shape mutations). A closed
    /// shape on a reassigned scalar isn't trustworthy: the other
    /// assignment may carry a different (unknown) value. The
    /// conditional-reassignment lattice disagreement is the modeled
    /// fix; this set is its trust-gate stand-in.
    #[serde(default)]
    pub reassigned_vars: HashSet<SymbolId>,

    /// DBIC `__PACKAGE__->source_name('X')` override for this file's result
    /// class — the registered SOURCE moniker when it differs from the class
    /// basename. `None` = the moniker is the basename (the common case).
    /// Consulted by `resolve_dbic_source_moniker` so a `resultset('X')`
    /// whose `X` is a source_name (not a basename) still finds its class.
    /// Per-file: the DBIC one-result-class-per-file convention makes this
    /// unambiguous in practice.
    #[serde(default)]
    pub dbic_source_name: Option<String>,

    /// Method verbs whose first hashref arg is keyed by the receiver class's
    /// columns (DBIC `search`/`create`/…). The plugin-declared verb set, baked
    /// here so query-time owner resolution can mint the column owner cross-file.
    #[serde(default)]
    pub column_keyed_verbs: HashSet<String>,
    /// Number of dynamic method-dispatch sites (`$obj->$method(...)`) in
    /// this file — calls whose method name is a scalar, not a bareword.
    /// They produce no nameable `MethodCall` ref (unless const-folding
    /// resolves the name), so they are invisible to the static reference
    /// graph. The `--heatmap` dead-code pass reads this as a per-workspace
    /// soundness gate: when any file dispatches dynamically, a zero-fan-in
    /// method can't be proven dead (Perl may reach it through this
    /// invisible edge), so it is NOT flagged.
    #[serde(default)]
    pub dynamic_dispatch_sites: u32,

    /// Callee-side markers: params whose type arrives from loader
    /// config (the `from_loader_config` ParamType flavor).
    #[serde(default)]
    pub loader_config_params: Vec<LoaderConfigParam>,
    /// Value-flow edges: every assignment/binding's `source → target` +
    /// extraction. The general provenance tier above the type witness bag.
    #[serde(default)]
    pub flow_edges: Vec<FlowEdge>,
    /// Class-keyed bag attachment names (`Member{..}.name`,
    /// `Member{.., Holds}.name`) with NO backing symbol/ref in this file — the
    /// declarative residue (parametric method declarations, plugin `Method`
    /// overrides, bridged entities under a foreign container) the relational
    /// rows cannot see. Derived generically from the final bag in
    /// `seal_unrowed_attachment_names`, so every attachment push site —
    /// current and future — is covered by construction rather than by
    /// enumeration. The consult pre-filter fails open on membership; sorted
    /// for binary search. Survives every eviction tier (the whole point:
    /// it speaks for the evicted bag).
    #[serde(default)]
    pub unrowed_attachment_names: Vec<String>,

    /// This analysis was produced from degraded inputs — a parse/extract
    /// failure, or a skipped cross-file macro gather (the on-open
    /// cached-only path). Degraded analyses may be SERVED (best effort
    /// beats nothing) but must never be PERSISTED: a cache row is
    /// validated only by its source file's stamp, so a frozen degraded
    /// blob would be re-served every future session. serde(skip): warm
    /// blobs are non-degraded by construction, no on-disk representation.
    #[serde(skip, default)]
    pub degraded: bool,

    /// This file's use-map pins (`leaf_namespace_pins`), derived once per
    /// analysis: the backward walk builds a `VisibilityAxis` for EVERY
    /// scanned file of EVERY query, and the derivation scans the symbol
    /// and ref tables. Sessional (serde-skipped) and immutable — the pins
    /// read tables the builder sealed; enrichment appends type/key refs,
    /// never a class spelling.
    #[serde(skip, default)]
    pub(crate) use_map_pins: std::sync::OnceLock<std::sync::Arc<UseMapPins>>,

    /// The id of the language driver that built this analysis — the origin
    /// identity `resolve()` derives pack routing from at CandidateSet
    /// construction (`is_pack_language`), so no verb handler carries the
    /// routing decision. Stamped by `PackDriver::analyze_with_path`;
    /// `"perl"` for the native builder and for cache blobs predating the
    /// field (serde default).
    #[serde(default = "default_language")]
    pub language: String,

    // Indices (built in post-pass — skipped by serde; call rebuild_all_indices() after deserialize)
    /// Union of `export` + `export_ok` for O(1) membership tests.
    /// Rebuilt by `build_indices` (called from `new` and `after_deserialize`),
    /// so it is valid for freshly-built and SQLite-cached modules alike.
    #[serde(skip, default)]
    export_lookup: HashSet<String>,
}

/// serde default for `FileAnalysis::language` — the native builder's id,
/// also what pre-field cache blobs deserialize as.
fn default_language() -> String {
    crate::model::conventions::PERL_LANGUAGE.to_string()
}

/// What one package in this file declares about itself. Keyed by package
/// name in `FileAnalysis::packages`, so every per-package consumer
/// (ancestry, the plugin trigger view, the framework fold, the role
/// diagnostics, `Surface::project`) resolves its facts in one lookup.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PackageFacts {
    /// Parent classes, from `use parent`/`use base`, `@ISA`, `class :isa`,
    /// `with`, and `__PACKAGE__->load_components`.
    #[serde(default)]
    pub parents: Vec<String>,

    /// Modules `use`-d inside the package. Powers trigger-matching for
    /// plugin query hooks (emit-path builder state isn't visible at
    /// cursor time).
    #[serde(default)]
    pub uses: Vec<String>,

    /// Detected framework mode (for the type resolver), set when
    /// `use Moo` / `use Mojo::Base` / `use Moose` etc. is observed.
    #[serde(default)]
    pub framework: Option<crate::model::witnesses::FrameworkFact>,

    /// A role's `requires` list: the method contracts a composing class
    /// must fulfill. The synthesized Method symbols carry the in-role
    /// resolution; this record feeds the composer-mismatch diagnostic
    /// (docs/adr/role-contracts.md).
    #[serde(default)]
    pub requires: Vec<String>,

    /// This package IS a role — the baked verdict behind
    /// `is_role_package`, fed by the builder's open role-maker set.
    #[serde(default)]
    pub is_role: bool,

    /// `parents` is INCOMPLETE — at least one `with`/`extends` argument
    /// didn't fold to a literal name (runtime-generated roles:
    /// `with ReportProxy(type => ...)`). `class_has_unresolved_ancestor`
    /// treats this as an unresolved edge so inheritance-dependent
    /// diagnostics stay honest-silent.
    #[serde(default)]
    pub dynamic_parents: bool,

    /// A `bless` in this file targets `pkg` — the class evidence a
    /// parent-less base class (DateTime, Path::Tiny) offers.
    #[serde(default)]
    pub blesses: bool,

    /// The class-flavor flags (`INTERFACE` / `TRAIT` / `ABSTRACT`) the
    /// package's class declaration carries. Stated here as well as on the
    /// symbol because a resident copy keeps this table and drops its
    /// symbols: a flavor question must not cost a decode.
    #[serde(default)]
    pub flavor: SymbolFlags,
}

impl PackageFacts {
    /// Fold a walk-time collector's per-lane maps into the stored table.
    /// The one seam between accumulating each lane independently (the
    /// builder, the pack skeleton) and the one-entry-per-package shape
    /// every consumer reads.
    pub fn fold(
        parents: HashMap<String, Vec<String>>,
        uses: HashMap<String, Vec<String>>,
        framework: HashMap<String, crate::model::witnesses::FrameworkFact>,
        requires: HashMap<String, Vec<String>>,
        roles: HashSet<String>,
        dynamic_parents: HashSet<String>,
        blessing: HashSet<String>,
    ) -> HashMap<String, PackageFacts> {
        let mut out: HashMap<String, PackageFacts> = HashMap::new();
        for (pkg, v) in parents {
            out.entry(pkg).or_default().parents = v;
        }
        for (pkg, v) in uses {
            out.entry(pkg).or_default().uses = v;
        }
        for (pkg, v) in framework {
            out.entry(pkg).or_default().framework = Some(v);
        }
        for (pkg, v) in requires {
            out.entry(pkg).or_default().requires = v;
        }
        for pkg in roles {
            out.entry(pkg).or_default().is_role = true;
        }
        for pkg in dynamic_parents {
            out.entry(pkg).or_default().dynamic_parents = true;
        }
        for pkg in blessing {
            out.entry(pkg).or_default().blesses = true;
        }
        out
    }

    /// Is this package a class: does it inherit, run a framework, or bless?
    /// The one spelling of the verdict that makes a named sub's `@_` head
    /// the invocant.
    pub fn is_class(&self) -> bool {
        !self.parents.is_empty() || self.framework.is_some() || self.blesses
    }
}

impl FileAnalysis {
    /// `pkg`'s locally declared parents (empty when it declares none) —
    /// the LOCAL half of the ancestry seam; `parents_of` adds the
    /// cross-file and app-surface edges.
    pub fn declared_parents(&self, pkg: &str) -> &[String] {
        self.packages.declared_parents(pkg)
    }

    /// Every package this file records, with its locally declared parents
    /// — the inheritance-edge enumeration for reverse-index builds and
    /// dependency sweeps.
    pub fn package_parent_edges(&self) -> impl Iterator<Item = (&String, &[String])> {
        self.packages.iter().map(|(pkg, f)| (pkg, f.parents.as_slice()))
    }

    /// Every identity this file names across files, first-named first: what
    /// it imports, the parents it declares, and the classes and packages its
    /// references name (`referenced_identities`). What a file asks the
    /// dependency tier for; every lane it reads survives a strip.
    /// The modules this file's plugin loads name.
    pub fn plugin_load_modules(&self) -> impl Iterator<Item = &str> {
        self.plugin.loads.iter().map(|l| l.module.as_str()).filter(|m| !m.is_empty())
    }

    pub fn used_identities(&self) -> Vec<String> {
        let mut seen: HashSet<&str> = HashSet::new();
        let imports = self.imports.iter().map(|i| i.module_name.as_str());
        let parents = self.package_parent_edges().flat_map(|(_, ps)| ps.iter().map(String::as_str));
        let referenced = self.referenced_identities.iter().map(String::as_str);
        imports
            .chain(parents)
            .chain(self.plugin_load_modules())
            .chain(referenced)
            .filter(|n| !n.is_empty() && seen.insert(n))
            .map(str::to_string)
            .collect()
    }

    /// `referenced_identities`: each class reference's identity as the file
    /// spells it and each class its own types name, less what the file
    /// declares.
    fn mint_referenced_identities(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .refs()
            .iter()
            .filter(|r| matches!(r.kind, RefKind::PackageRef))
            .map(|r| self.spelled_identity(r))
            .collect();
        // A class the type of one of this file's values names is one its
        // chains walk through, whether or not any token spells it
        // (`->resultset('X')` is a `DBIx::Class::ResultSet`).
        for w in self.witnesses.all() {
            match &w.payload {
                crate::model::witnesses::WitnessPayload::InferredType(t) => {
                    t.for_each_class_name(&mut |c| out.push(c.to_string()))
                }
                crate::model::witnesses::WitnessPayload::ReturnExpr(re) => {
                    re.for_each_class_name(&mut |c| out.push(c.to_string()))
                }
                _ => {}
            }
        }
        out.retain(|id| !id.is_empty() && !self.packages.contains_key(id) && self.find_type_decl(id).is_none());
        out.sort();
        out.dedup();
        out
    }

    /// Modules `use`-d inside `pkg`.
    pub fn package_uses(&self, pkg: &str) -> &[String] {
        self.packages.get(pkg).map_or(&[], |f| f.uses.as_slice())
    }

    /// `pkg`'s detected framework mode, if any.
    pub fn package_framework(&self, pkg: &str) -> Option<crate::model::witnesses::FrameworkFact> {
        self.packages.get(pkg).and_then(|f| f.framework)
    }

    /// The method contracts `pkg` requires of its composers (empty unless
    /// `pkg` is a role that declared `requires`).
    pub fn role_requires(&self, pkg: &str) -> &[String] {
        self.packages.get(pkg).map_or(&[], |f| f.requires.as_slice())
    }

    /// Is `pkg`'s recorded parent list incomplete (a `with`/`extends`
    /// argument that didn't fold to a literal name)?
    pub fn has_dynamic_parents(&self, pkg: &str) -> bool {
        self.packages.get(pkg).is_some_and(|f| f.dynamic_parents)
    }
}

/// Read a package's declared parents from any store that keys them by
/// package name — the builder's walk-time map (facts still accumulating)
/// or a finished `FileAnalysis`'s table. `parents_of` and the isa walkers
/// take this so the union/injection policy has one body regardless of
/// which side holds the facts.
pub trait LocalParents {
    fn declared_parents(&self, package: &str) -> &[String];
    /// Names the parent graph's content, like the bag's generation: a memo
    /// that outlives one query keys on it. A store that cannot change while
    /// it is read answers a constant.
    fn generation(&self) -> u64;
    /// The packages here naming `parent` as a parent, sorted.
    fn local_children(&self, parent: &str) -> Vec<String>;
    /// Whether `package`'s parents are set at run time beyond those named.
    fn has_dynamic_parents(&self, _package: &str) -> bool {
        false
    }
}

fn children_in<'a, V: 'a>(map: impl Iterator<Item = (&'a String, &'a V)>, parents: impl Fn(&V) -> &[String], parent: &str) -> Vec<String> {
    let mut out: Vec<String> = map.filter(|(_, v)| parents(v).iter().any(|p| p == parent)).map(|(k, _)| k.clone()).collect();
    out.sort();
    out
}

impl LocalParents for HashMap<String, Vec<String>> {
    fn declared_parents(&self, package: &str) -> &[String] {
        self.get(package).map_or(&[], |v| v.as_slice())
    }
    fn generation(&self) -> u64 {
        0
    }
    fn local_children(&self, parent: &str) -> Vec<String> {
        children_in(self.iter(), |v| v.as_slice(), parent)
    }
}

impl LocalParents for HashMap<String, PackageFacts> {
    fn declared_parents(&self, package: &str) -> &[String] {
        self.get(package).map_or(&[], |f| f.parents.as_slice())
    }
    fn generation(&self) -> u64 {
        0
    }
    fn local_children(&self, parent: &str) -> Vec<String> {
        children_in(self.iter(), |f| f.parents.as_slice(), parent)
    }
    fn has_dynamic_parents(&self, package: &str) -> bool {
        self.get(package).is_some_and(|f| f.dynamic_parents)
    }
}

/// The builder's parent graph while the walk and plugins still extend it.
/// Every write goes through a method that draws a fresh generation, so the
/// fold memo sees a parent added mid-build without anyone remembering to
/// tell it.
#[derive(Debug, Default)]
pub struct PackageParents {
    parents: HashMap<String, Vec<String>>,
    dynamic: HashSet<String>,
    generation: u64,
}

impl PackageParents {
    pub fn get(&self, package: &str) -> Option<&Vec<String>> {
        self.parents.get(package)
    }

    pub fn contains_key(&self, package: &str) -> bool {
        self.parents.contains_key(package)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Vec<String>)> {
        self.parents.iter()
    }

    pub fn to_map(&self) -> HashMap<String, Vec<String>> {
        self.parents.clone()
    }

    pub fn push(&mut self, package: String, parent: String) {
        self.extend(package, std::iter::once(parent));
    }

    pub fn extend(&mut self, package: String, parents: impl IntoIterator<Item = String>) {
        self.generation = crate::model::witnesses::next_generation();
        self.parents.entry(package).or_default().extend(parents);
    }

    /// A parent that never folded to a name: the package's ancestry is
    /// not the list it names.
    pub fn mark_dynamic(&mut self, package: String) {
        if !self.dynamic.contains(&package) {
            self.generation = crate::model::witnesses::next_generation();
            self.dynamic.insert(package);
        }
    }

    pub fn dynamic(&self) -> &HashSet<String> {
        &self.dynamic
    }

    /// `@ISA = (...)` replaces rather than appends.
    pub fn replace(&mut self, package: String, parents: Vec<String>) {
        self.generation = crate::model::witnesses::next_generation();
        self.parents.insert(package, parents);
    }
}

impl LocalParents for PackageParents {
    fn declared_parents(&self, package: &str) -> &[String] {
        self.parents.declared_parents(package)
    }
    fn generation(&self) -> u64 {
        self.generation
    }
    fn local_children(&self, parent: &str) -> Vec<String> {
        self.parents.local_children(parent)
    }
    fn has_dynamic_parents(&self, package: &str) -> bool {
        self.dynamic.contains(package)
    }
}

/// The framework twin of [`LocalParents`]: read a package's detected
/// framework from either side's store.
pub trait PackageFrameworks {
    fn framework_of(&self, package: &str) -> Option<crate::model::witnesses::FrameworkFact>;
}

impl PackageFrameworks for HashMap<String, crate::model::witnesses::FrameworkFact> {
    fn framework_of(&self, package: &str) -> Option<crate::model::witnesses::FrameworkFact> {
        self.get(package).copied()
    }
}

impl PackageFrameworks for HashMap<String, PackageFacts> {
    fn framework_of(&self, package: &str) -> Option<crate::model::witnesses::FrameworkFact> {
        self.get(package).and_then(|f| f.framework)
    }
}

/// Everything the builder hands over to construct a `FileAnalysis`.
/// Field-named so a swapped pair of same-typed tables can't compile
/// silently the way positional args could, and hand-crafted test FAs
/// spell only the tables they use (`..Default::default()`).
///
/// Lanes that own their fields on the analysis (`PackFacts`,
/// `PluginFacts`, the per-package `PackageFacts` table) cross this
/// boundary as themselves — `new` moves them in whole. The symbol and ref
/// axes stay flat vecs: the builder appends to them as it walks, and
/// `SymbolTable`/`RefTable` adopt the finished vec.
#[derive(Default)]
pub struct FileAnalysisParts {
    pub scopes: Vec<Scope>,
    pub symbols: Vec<Symbol>,
    pub refs: Vec<Ref>,
    /// The build's per-site macro delegation column over `refs`.
    pub ref_delegates: RefDelegates,
    pub fold_ranges: Vec<FoldRange>,
    pub unreadable: Vec<Span>,
    pub imports: ImportTable,
    pub call_bindings: Vec<CallBinding>,
    pub packages: HashMap<String, PackageFacts>,
    pub pack: PackFacts,
    pub plugin: PluginFacts,
    pub export: Vec<String>,
    pub export_ok: Vec<String>,
    pub export_tags: HashMap<String, Vec<String>>,
    pub reexport_modules: Vec<String>,
    pub lib_roots: Vec<String>,
    pub type_provenance: HashMap<SymbolId, TypeProvenance>,
    pub namespace_ranges: Vec<NamespaceRange>,
    pub witnesses: crate::model::witnesses::WitnessBag,
    pub provisional_dispatches: Vec<ProvisionalDispatch>,
    pub guard_sites: Vec<GuardSite>,
    pub arrow_deref_sites: Vec<ArrowDerefSite>,
    pub attr_projections: Vec<AttrProjection>,
    pub reassigned_vars: HashSet<SymbolId>,
    pub dbic_source_name: Option<String>,
    pub column_keyed_verbs: HashSet<String>,
    pub dynamic_dispatch_sites: u32,
    pub loader_config_params: Vec<LoaderConfigParam>,
    pub flow_edges: Vec<FlowEdge>,
}

/// One domain-typing use-site: the `slot` field was compared/assigned
/// against `value` at `slot_span`. `value`'s enum resolves cross-file at
/// query time — an enumerator carries its `enum` (the enum-container
/// work). Language-generic evidence: a Perl field source mints
/// the same rows off its own accesses.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomainSite {
    pub slot: String,
    pub value: String,
    pub slot_span: Span,
}

/// A slot's resolved domain: the enum it is *used as*. The domain is a
/// defeasible refinement for human surfaces; the storage type underneath is
/// what flows (the hover site composes its own storage-leaf display).
/// `confidence` is the dominant enum's share of the coherence vote.
#[derive(Debug, Clone, PartialEq)]
pub struct NominalDomain {
    pub domain: String,
    pub confidence: f32,
}

/// "This file loads plugin `name`, passing the config value at
/// `config_span`" — the caller half of loader-config param typing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginLoadFact {
    pub name: String,
    pub config_span: Option<Span>,
    /// The module the load names (`PluginLoadFact::new`). A file's
    /// demand: the plugin's `register` runs at load.
    #[serde(default)]
    pub module: String,
    /// The loading call's receiver and the class it must be
    /// (`$app->plugin('X')` loads only on a Mojolicious): the load holds
    /// until a reader settles it with the index. A function-form load
    /// (`plugin 'X'` in a Lite script) has none.
    #[serde(default)]
    pub receiver: Option<ReceiverIsa>,
}

/// A [`PluginLoadFact`] as a reader sees it: its receiver settled, its config
/// value typed, both with the reader's index.
#[derive(Debug, Clone, PartialEq)]
pub struct SettledLoad {
    pub name: String,
    pub config: Option<InferredType>,
}

impl PluginLoadFact {
    /// A load of `name`: a bare name loads from `namespace` where the
    /// loader has one (`plugin 'Minion'`), any other loads itself
    /// (`start_app('MyApp')`).
    pub fn new(name: String, config_span: Option<Span>, namespace: Option<&str>, receiver: Option<ReceiverIsa>) -> Self {
        let spellings = &crate::model::conventions::PERL_SPELLINGS;
        let module = match (crate::model::conventions::split_qualified(&name, spellings), namespace) {
            ((Some(_), _), _) => name.clone(),
            (_, Some(ns)) => crate::model::conventions::join_qualified(ns, &name, crate::model::conventions::PERL_SEP),
            (_, None) => name.clone(),
        };
        PluginLoadFact { name, config_span, module, receiver }
    }
}

/// "This param's type arrives from whoever loads me" — the callee
/// half. `in_role` re-gates at enrichment (the package must still
/// isa the declaring role/class); `fallback` is the rule's static type,
/// asserted when no caller agrees on a shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoaderConfigParam {
    pub variable: String,
    pub scope: ScopeId,
    pub in_role: String,
    pub fallback: InferredType,
}

/// One projection of a field/attr decl — the entity that encodes group
/// membership directly. A decl is ONE name spelled several ways; each
/// spelling is minted AT BUILD by the synthesis that knows the
/// semantics: Moo/Moose/Mojo::Base `has` mints `CtorKey` + `Accessor` +
/// `InternalKey` (hash-backed repr — the repr gate IS whether
/// `InternalKey` was minted), Corinna fields mint `CtorKey`/`Accessor`
/// only (fields are not hash entries), plugins enroll name-mapped
/// accessors via `EmitAction::Method.attr`. Group features (rename /
/// references union) walk the stored projections — no scattered
/// query-time re-derivation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AttrProjection {
    pub class: String,
    pub attr: String,
    pub kind: AttrProjectionKind,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AttrProjectionKind {
    /// `Class->new(attr => …)` constructor key.
    CtorKey,
    /// `$self->{attr}` internal hash slot. Minted ONLY by hash-backed
    /// synthesis; membership matching is STRICT `HashKeyOwner::Class`
    /// equality (never `found_by` — that broadening would leak other
    /// subs' same-named arg keys into the group).
    InternalKey,
    /// An accessor method; `affix = (prefix, suffix)` when the name
    /// embeds the attr (rename re-derives it), `None` = references-only.
    Accessor {
        method: String,
        affix: Option<(String, String)>,
    },
}

impl AttrProjection {
    /// Derive the accessor affix by locating the attr inside the method
    /// name (`_has_token` = `_has` + `_token`). Done once, at minting.
    pub fn accessor(class: String, attr: String, method: String) -> Self {
        let affix = method.find(attr.as_str()).map(|i| {
            (
                method[..i].to_string(),
                method[i + attr.len()..].to_string(),
            )
        });
        AttrProjection {
            class,
            attr,
            kind: AttrProjectionKind::Accessor { method, affix },
        }
    }
}

/// Cross-file-facing facts of a field group — see
/// `FileAnalysis::field_projections_at`.
pub struct FieldProjections {
    pub class: String,
    pub bare: String,
    /// The named input that takes this name: the constructor's for a
    /// constructor attr, the callable's for a by-name parameter.
    pub input: Option<HashKeyOwner>,
    /// The group is an attribute of `class`, so the class's projections of
    /// the name (accessors, slots, columns) join it and an ancestor's
    /// same-named attr may be its root. A parameter's group is its
    /// callable's alone.
    pub attr: bool,
    pub has_reader: bool,
    /// The family the reader spelling is asked as: an accessor is called,
    /// whatever backs it; a member that IS the field (python's class-body
    /// binding, `obj.count`) is read.
    pub reader_kind: MemberKind,
    /// An `InternalKey` projection was minted (hash-backed repr) —
    /// `$obj->{attr}` slot pokes join the group, cross-file included.
    pub has_internal: bool,
    /// A `Class(class)`-owned `HashKeyDef` backs this attr (DBIC columns,
    /// `Class::Accessor`): the key is reached `found_by`-style, so every
    /// access named `attr` — direct deref `$row->{attr}`, search/find/update
    /// arg keys (`Sub{class, verb}`-owned) — joins the group. Distinct from
    /// `has_internal` (STRICT `Class` match, Moo/bless internal slots).
    pub has_class_key: bool,
    /// Per-class PRIVATE storage (a Corinna `field $x`), never inherited, so
    /// the inheritance bridge must NOT widen the group to an ancestor's
    /// same-named field. A `has`/column pair and a python class-body member
    /// are shared down the hierarchy.
    pub private: bool,
    /// Origin-file variable spellings (decl + body uses), bare-adjusted.
    pub variable_spans: Vec<Span>,
    /// The DECLARATION subset of `variable_spans` — the `has`/column token,
    /// or the `field $x` decl. Goto-def is the projection that wants just
    /// this; references/rename take every spelling.
    pub decl_spans: Vec<Span>,
    /// Plugin-declared, name-mapped members (`predicate => has_size`).
    /// `affix` = `(prefix, suffix)` when the method name embeds the attr —
    /// rename re-derives the name; `None` = references-only member.
    pub mapped: Vec<MappedMember>,
}

#[derive(Debug, Clone)]
pub struct MappedMember {
    pub method: String,
    pub affix: Option<(String, String)>,
}

/// One field/attr-group entity: the facts the projection union needs.
/// A field's variable spellings live on `spelling_sym` — a Corinna field's
/// own lexical, or the bare name a member was declared with from one token
/// (`Symbol::declared_with`). Moo `has` attrs have no variable side — their
/// decl token is the synthesized pair's selection span.
struct FieldGroup {
    spelling_sym: Option<SymbolId>,
    private: bool,
    decl_span: Option<Span>,
    class: String,
    bare: String,
    input: Option<HashKeyOwner>,
    attr: bool,
    has_reader: bool,
    reader_kind: MemberKind,
}

/// Occurs-check + memo node for the `expr_type_at_span` ⇄
/// `method_call_return_type_via_bag` mutual recursion. The pair hops
/// across FileAnalysis instances (a chained cross-file return-type query
/// re-enters the receiver's file) and mints a fresh `ReducerRegistry`
/// query per hop, so the registry's own bag-keyed visited set never sees
/// the repeat — only this outer guard can. Keyed by the file's
/// bag (`BagId`) and span/ref, as the registry's own is.
#[derive(PartialEq, Eq, Hash, Clone, Copy)]
enum ResolveNode {
    /// `expr_type_at_span(span)` of a file.
    Expr(crate::model::witnesses::BagId, Span, crate::model::witnesses::Reads),
    /// `method_call_return_type_via_bag(ref_idx)` of a file.
    MethodCall(crate::model::witnesses::BagId, usize, crate::model::witnesses::Reads),
}

thread_local! {
    /// Per-thread active-resolution stack (the occurs check). Rayon build
    /// workers each own one; never a shared field (these are `&self`
    /// methods).
    static RESOLVE_STACK: std::cell::RefCell<Vec<ResolveNode>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Per-thread memo, alive only for the duration of one outermost
    /// resolution (cleared when the stack drains). Collapses the
    /// exponential re-computation of a node reached through many parents
    /// in a dense cross-file return-type graph — the cycle guard bounds
    /// *depth*, this bounds *work*. Within one outermost resolution the
    /// FileAnalyses are immutable, so a node's answer is stable and safe
    /// to reuse; on-path (cycle-blocked) answers are never memoized.
    static RESOLVE_MEMO: std::cell::RefCell<HashMap<ResolveNode, (Option<InferredType>, bool)>> =
        std::cell::RefCell::new(HashMap::new());
    /// Times `enter` refused a node (on the path, or past the depth cap).
    /// An answer whose subtree saw a refusal depends on the path it was
    /// asked from, so it is never shared beyond that path's resolution.
    static RESOLVE_REFUSALS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Open `ResolvePass` scopes on this thread.
    static RESOLVE_PASSES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Shortest fluent chain for which a `ResolvePass` pays off. Gated on cost,
/// measured 2026-10-13 (cold `--check` A/B, single-threaded): on real
/// projects, whose chains are short, keeping and sifting the memo made the
/// stamp pass 7-8% slower (ensembl, Znuny). Below this length every chase is
/// short anyway, so only a file with a long chain pays the bookkeeping.
pub(crate) const PASS_MIN_CHAIN: usize = 32;

/// Keeps path-independent resolve answers across top-level resolutions for
/// as long as it lives. Only sound while every FileAnalysis the resolutions
/// can reach is immutable and alive, so it borrows the one analysis it
/// serves and refuses to open when an index could reach others.
pub(crate) struct ResolvePass<'a>(std::marker::PhantomData<&'a FileAnalysis>);

impl<'a> ResolvePass<'a> {
    /// `None` when `module_index` is present, when the file has no chain
    /// long enough to pay for the bookkeeping (`PASS_MIN_CHAIN`), or when the
    /// build memos are off (`build_memos_disabled`): every top-level
    /// resolution then starts from an empty memo.
    pub(crate) fn open(
        analysis: &'a FileAnalysis,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<Self> {
        if module_index.is_some()
            || analysis.refs.longest_call_chain() < PASS_MIN_CHAIN
            || crate::model::witnesses::build_memos_disabled()
        {
            return None;
        }
        RESOLVE_PASSES.with(|p| p.set(p.get() + 1));
        Some(ResolvePass(std::marker::PhantomData))
    }
}

impl Drop for ResolvePass<'_> {
    fn drop(&mut self) {
        let left = RESOLVE_PASSES.with(|p| {
            p.set(p.get() - 1);
            p.get()
        });
        if left == 0 && RESOLVE_STACK.with(|s| s.borrow().is_empty()) {
            // Replaced, not cleared: the map is thread-local on a long-lived
            // worker, and `clear` would keep a whole pass's capacity forever.
            let held = RESOLVE_MEMO.with(|m| std::mem::take(&mut *m.borrow_mut()).len());
            crate::util::ghost_stats::count_by("resolve_pass.entries_at_close", held as u64);
        }
    }
}

impl FileAnalysis {
    /// Shares settled registry answers across the queries of one pass over
    /// this analysis under `module_index` — the receiver stamp, a file's
    /// lints. A pass asks one query per site, and a site whose value flows
    /// through earlier ones (`$x = $x->add()`, N times) re-walks every one of
    /// them: quadratic, and past the query's work budget the late sites
    /// answer nothing. Holds `self` immutable for its life.
    pub(crate) fn query_pass<'a>(
        &'a self,
        module_index: Option<&'a dyn CrossFileLookup>,
    ) -> crate::model::witnesses::FoldMemoScope<'a> {
        crate::model::witnesses::FoldMemoScope::for_pass(&self.witnesses, module_index)
    }
}

/// Depth budget for a genuinely (non-cyclic) deep chain — the occurs check
/// is the primary termination guarantee. Not a stack guard: both resolvers
/// enter through `with_stack_headroom`, so the stack grows past any cap.
/// A fluent chain of N calls nests 2N deep (call ⇄ receiver expression).
const RESOLVE_DEPTH_CAP: usize = 256;

/// Entry cap on the stack-scoped memo. A dense workspace's reachable
/// return-type graph is bounded by its ref count; this only fires on a
/// pathological blow-up, degrading to recompute (still terminating via
/// the occurs check) rather than growing unbounded.
const RESOLVE_MEMO_CAP: usize = 50_000;

/// RAII stack frame. `enter` returns `None` when `node` is already on
/// the active stack (a return-type cycle → answer `None` instead of
/// re-entering) or the depth cap is hit; otherwise pushes and pops on
/// unwind. When the stack drains back to empty the memo is cleared, so
/// it never outlives the outermost resolution.
struct ResolveGuard {
    node: ResolveNode,
    refusals_before: u64,
    truncations_before: u64,
}

impl ResolveGuard {
    fn enter(node: ResolveNode) -> Option<Self> {
        RESOLVE_STACK.with(|s| {
            let mut st = s.borrow_mut();
            if st.len() >= RESOLVE_DEPTH_CAP || st.contains(&node) {
                RESOLVE_REFUSALS.with(|c| c.set(c.get() + 1));
                None
            } else {
                st.push(node);
                Some(ResolveGuard {
                    node,
                    refusals_before: RESOLVE_REFUSALS.with(|c| c.get()),
                    truncations_before: crate::model::witnesses::query_rec_truncations(),
                })
            }
        })
    }

    /// Memo lookup for `node` — hits only survive within one outermost
    /// resolution (the guard clears the map on drain), or for the life of a
    /// `ResolvePass` when the answer was path-independent.
    fn memo_get(node: &ResolveNode) -> Option<Option<InferredType>> {
        let (ty, shareable) = RESOLVE_MEMO.with(|m| m.borrow().get(node).cloned())?;
        crate::util::ghost_stats::count("resolve_memo.hit");
        if !shareable {
            // Reading a path-dependent answer makes the reader path-dependent.
            RESOLVE_REFUSALS.with(|c| c.set(c.get() + 1));
        }
        Some(ty)
    }

    /// Record this frame's answer. It is path-independent when nothing in
    /// its subtree was refused by the occurs check or either depth cap.
    fn store(self, ty: Option<InferredType>) {
        let shareable = RESOLVE_REFUSALS.with(|c| c.get()) == self.refusals_before
            && crate::model::witnesses::query_rec_truncations() == self.truncations_before;
        RESOLVE_MEMO.with(|m| {
            let mut mm = m.borrow_mut();
            if mm.len() < RESOLVE_MEMO_CAP {
                mm.insert(self.node, (ty, shareable));
            }
        });
    }
}

impl Drop for ResolveGuard {
    fn drop(&mut self) {
        RESOLVE_STACK.with(|s| {
            let mut st = s.borrow_mut();
            st.pop();
            if st.is_empty() {
                RESOLVE_MEMO.with(|m| {
                    if RESOLVE_PASSES.with(|p| p.get()) > 0 {
                        m.borrow_mut().retain(|_, (_, shareable)| *shareable);
                    } else {
                        m.borrow_mut().clear();
                    }
                });
            }
        });
    }
}


#[cfg(test)]
#[path = "file_analysis_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "call_ref_index_tests.rs"]
mod call_ref_index_tests;
#[cfg(test)]
mod use_map_tests;
#[cfg(test)]
mod ask_order_tests;
#[cfg(test)]
mod query_pass_tests;
#[cfg(test)]
mod shape_stress_tests;
#[cfg(test)]
mod safe_cuts_tests;
#[cfg(test)]
mod store_afresh_tests;
#[cfg(test)]
mod join_law_tests;
#[cfg(test)]
mod dispatch_tests;

#[cfg(test)]
#[path = "parametric_resultset_tests.rs"]
mod parametric_resultset_tests;

#[cfg(test)]
#[path = "call_demand_tests.rs"]
mod call_demand_tests;

#[cfg(test)]
#[path = "scalar_context_tests.rs"]
mod scalar_context_tests;

#[cfg(test)]
#[path = "return_expr_tests.rs"]
mod return_expr_tests;
