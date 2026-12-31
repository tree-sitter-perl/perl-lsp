//! The span-free cross-file Surface (`docs/adr/storage-engine.md`).
//!
//! A position-independent projection of one file's cross-file-VISIBLE facts.
//! Equality of two Surfaces means "no cross-file-visible change": a body
//! edit, a reformat, a comment, a private-local rename must yield an EQUAL
//! Surface — that equality is the early-cutoff firewall the freshness engine
//! gates on (rebuild → Surface equal? → stop; else re-enrich exactly the
//! dirty consumers). One smuggled span collapses the firewall silently, so:
//!
//! - **No spans, no `Point`s, no byte offsets, no `ScopeId`/`SymbolId`/
//!   `RefIdx`, anywhere.** Every one of those shifts on unrelated edits.
//!   The equality tests are the regression net; a Surface field addition
//!   without an equality test is a review reject (`docs/adr/storage-engine.md`).
//!   The FileAnalysis→Surface direction is compiler-enforced:
//!   `FileAnalysis::surface_feed` destructures every field with no `..`,
//!   so a new field cannot compile until classified as projected or
//!   reasoned-not-visible.
//! - **Typed fields, not display strings** — `Option<InferredType>`, never
//!   `"returns Foo"` (rule #10's lossy-string form). File-internal
//!   attachment identities inside a type (a `CodeRef` body edge) are
//!   sanitized by `despan` below.
//! - **Canonical ordering.** Everything is sorted so builder iteration
//!   order can never masquerade as a semantic change.
//!
//! The Surface is NOT the outline: `documentSymbol` is span-bearing and
//! type-blind — riding it would both under-invalidate (return-type/body
//! `@ISA` edits keep the symbol list identical) and over-invalidate (every
//! sub moves on reformat). The Surface is the lower, position-independent
//! layer; the outline stays a span-bearing sibling.

use serde::{Deserialize, Serialize};

use crate::model::file_analysis::{
    CleanedNames, FileAnalysis, HashKeyOwner, ImportedSymbol, InferredType, Returns, SymKind,
};

/// One package/class/namespace's cross-file-visible facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PackageSurface {
    pub name: String,
    /// Resolved isa/roles/loaded components, post-fold (`PackageFacts::parents`).
    pub parents: Vec<String>,
    /// The classes it hands a member it lacks to (`PackageFacts::forwards`).
    pub forwards: Vec<String>,
    /// Is this package a role (plugin-declared role-maker verdict)?
    pub is_role: bool,
    /// Class-flavor flag bits (`PackageFacts::flavor`): a class turning
    /// into an interface or a trait changes how a consumer resolves
    /// through it.
    pub flavor: u64,
    /// Cross-file-callable members, sorted by (name, kind).
    pub methods: Vec<MethodSurface>,
    /// Cross-file-visible non-callables owned by this package (class
    /// fields, named-enum constants, `our` globals), sorted by (name, kind).
    pub values: Vec<ValueSurface>,
}

/// One callable's cross-file-visible contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodSurface {
    pub name: String,
    /// `SymKind` discriminant via `sym_kind_code` — a method vs sub vs
    /// handler distinction IS cross-file-visible (dispatch differs).
    pub kind: u8,
    /// Declared arity (total, required, variadic) when the language mints
    /// it — the overload-ranking axis.
    pub arity: Option<(usize, usize, bool)>,
    /// Hash keys owned by this sub (`HashKeyOwner::Sub`) — the
    /// imported-hash-key completion surface.
    pub hash_keys: Vec<String>,
    /// The names this callable takes as named arguments
    /// (`HashKeyOwner::Input`) — the call-argument completion surface.
    pub input_keys: Vec<String>,
    /// Each name a call may pass an argument by, with the place that same
    /// parameter fills when it is passed by place. The rows of what the file
    /// answers tell a call's arguments by place, so this says what a call by
    /// name answers.
    pub names: Vec<(String, Option<u32>)>,
    /// How a call to this ends, as far as this file alone can tell, and
    /// whether it writes the arguments it is handed (`local_ends`). `None`:
    /// nothing the file states, as for a plugin's gated candidate and a
    /// callable declared without a body.
    pub ends: Option<crate::model::witnesses::Ends>,
}

/// One cross-file-visible non-callable: a C global / enum constant /
/// struct field, a Perl `our` package global. Adding, removing, or
/// re-kinding one IS a cross-file change (member access, bare-value
/// reads, goto-def all see it) — without these the cpp firewall reads a
/// new global as Unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueSurface {
    pub name: String,
    /// `SymKind` discriminant via `sym_kind_code`.
    pub kind: u8,
}

/// One member a [`GatedEmission`](crate::model::file_analysis::GatedEmission)
/// would add (`FileAnalysis::gated_candidates`), span-free, under the package
/// it lands in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatedSurface {
    pub package: Option<String>,
    pub member: MethodSurface,
    /// The return the plugin states for it, `despan`ned.
    pub returns: Option<InferredType>,
}

/// One `#define`'s cross-file-visible contract. Under textual inclusion
/// the BODY is semantics for every consumer (an expansion change with an
/// unchanged name would silently under-invalidate without it), and the
/// guard trail decides which definition a config sees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroSurface {
    pub name: String,
    pub params: Option<Vec<String>>,
    pub body: String,
    pub guards: Vec<String>,
}

/// What one `use` brings the package it is in, and what is cleaned of it
/// again (`ImportTable::cleaned_of`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSurface {
    pub package: String,
    pub module: String,
    /// It calls no `import`.
    pub empty_import: bool,
    pub names: Vec<ImportedSymbol>,
    pub cleaned: Vec<CleanedNames>,
}

/// A sub installed under a computed name, or into a computed package.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ComputedSubSurface {
    pub fills: String,
    pub unplaced: bool,
    pub name: crate::model::file_analysis::StringPattern,
    pub by: crate::model::file_analysis::NamedBy,
}

/// The whole file's span-free cross-file surface. `Default` is the empty
/// surface (a file exporting nothing).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Surface {
    pub packages: Vec<PackageSurface>,
    /// Cross-file-visible values with no owning package (C file-scope
    /// globals / anonymous-enum constants), sorted.
    pub free_values: Vec<ValueSurface>,
    /// Package-less callables — C's dominant export shape (free functions;
    /// also file-scope Perl subs in packageless scripts). Sorted like
    /// package methods.
    pub free_methods: Vec<MethodSurface>,
    /// `#define`s, sorted by (name, guards) — config variants of one name
    /// each surface.
    pub macros: Vec<MacroSurface>,
    /// Raw `#include` specs (pack languages), sorted. A header adding or
    /// dropping an include changes every consumer's transitive closure —
    /// cross-file-visible even though nothing else moved.
    pub includes: Vec<String>,
    /// Modules this file loads (`use`/`require`/plugin loads) — the
    /// DEPENDENCY half of the freshness edge: this file's enrichment
    /// depends on the Surface of each import ∪ parent ∪ bridge.
    pub imports: Vec<String>,
    /// The modules the file may run without loading, sorted: what another
    /// file is sure to have loaded turns on it.
    pub maybe_loaded: Vec<(String, crate::model::file_analysis::LoadRuns)>,
    /// What each `use` line brings the package it is in: a name another file
    /// of the package can call, and one a call of the class's method runs
    /// ahead of what the class inherits. Sorted by package, each package's in
    /// the order written (the later one wins).
    pub brought: Vec<ImportSurface>,
    /// Files this file runs by path, each with the package it runs in,
    /// sorted. A load joins two files' packages, so adding or dropping one
    /// changes what a bare name means in both.
    pub file_loads: Vec<(crate::model::file_analysis::StringPattern, Option<String>, crate::model::file_analysis::LoadRuns)>,
    /// Which export lists hold names that can't be read.
    pub unread_exports: crate::model::file_analysis::UnreadExports,
    /// Subs installed under computed names, by the package they may fill: a
    /// missing name of that package is not known to be missing. One no
    /// package is known for may be any class's override of the name.
    pub computed_subs: Vec<ComputedSubSurface>,
    /// Every class the file names or its values are of, and declares none
    /// of (`FileAnalysis::used_identities`), sorted: the files whose change
    /// can move an answer of this one. Perl needs no `use` to call
    /// `Pg->new`, so the imports alone miss some. Says whom this file reads,
    /// not what it offers, so it takes no part in the fingerprint.
    pub uses: Vec<String>,
    /// The prototypes that change how a call of the file's subs reads,
    /// sorted.
    pub prototypes: Vec<crate::model::file_analysis::PrototypeRow>,
    pub exports: Vec<String>,
    pub exports_ok: Vec<String>,
    /// Plugin loads that carry a config value: load-name → the value's shape,
    /// sorted.
    ///
    /// Cross-file-visible even though it names nothing this file exports. The
    /// LOADED module's `register($self, $conf)` gets `$conf` typed from here,
    /// and its consumers' unknown-hash-key diagnostics key off the resulting
    /// CLOSED shape — so an edit that only adds a key to the config hash
    /// changes no member anywhere and must still flip the verdict. Without it
    /// the verdict reads Unchanged, no open consumer re-enriches, and every one
    /// of them keeps diagnosing against the old key set for the rest of the
    /// session.
    pub loader_shapes: Vec<(String, crate::model::file_analysis::ConfigSlot, InferredType)>,
    /// `%EXPORT_TAGS` membership, tag → sorted members. A member moving
    /// between tags (or a tag rename) changes what a consumer's
    /// `use Foo qw(:tag)` binds even when the flat `exports_ok` set is
    /// unchanged — the grouping itself is cross-file semantics.
    pub export_tags: Vec<(String, Vec<String>)>,
    pub reexports: Vec<String>,
    /// Classes plugin namespaces in THIS file bridge content onto.
    pub plugin_bridges: Vec<String>,
    /// What plugin emissions deferred on a cross-file class gate would
    /// add. Whether a gate fires is the reader's question; what the emission
    /// adds is this file's to state.
    pub gated: Vec<GatedSurface>,
    /// The rails plugins declare.
    pub rails: Vec<crate::model::file_analysis::Rail>,
    /// The stamp of the file's equations (`FileAnalysis::equations_stamp`):
    /// while it stands, so does every answer the file gives. An edit that
    /// moves it may still have moved no answer, which `edge_digest` says.
    pub equations: u64,
}

/// How a call to one of a file's callables ends, as far as the file alone
/// can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CallableEnds<'s> {
    pub name: &'s str,
    pub package: Option<&'s str>,
    pub ends: crate::model::witnesses::Ends,
}

/// `Surface::callable_ends` read off a whole analysis.
pub fn callable_ends(fa: &FileAnalysis) -> Vec<CallableEnds<'_>> {
    use crate::model::file_analysis::SymbolDetail;
    // Every callable's answer reads what is worked out once for the file.
    let _answer_memo = crate::model::witnesses::FoldMemoScope::enter_unless_open();
    fa.symbols()
        .every()
        .filter(|s| {
            matches!(s.kind, SymKind::Sub | SymKind::Method)
                && !matches!(s.detail, SymbolDetail::Sub { lexical: true, .. })
                && !s.flags.intersects(crate::model::file_analysis::SymbolFlags::REPLACED | crate::model::file_analysis::SymbolFlags::BODILESS)
        })
        .map(|s| CallableEnds { name: &s.name, package: s.package.as_deref(), ends: fa.local_ends(s.id) })
        .collect()
}

/// How much of a file a projection solves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceDepth {
    /// Every member's ends solved, for the readers that ask them of a copy
    /// with no bag.
    Solved,
    /// Structure only (names, kinds, arity, keys, imports); a member's ends
    /// are left to the reader that asks.
    Equations,
}

/// `MethodSurface::names` of a callable.
fn names_of(sym: &crate::model::file_analysis::Symbol) -> Vec<(String, Option<u32>)> {
    let crate::model::file_analysis::SymbolDetail::Sub { params, .. } = &sym.detail else { return Vec::new() };
    crate::model::file_analysis::arguments_of(params).filter_map(|(p, place)| Some((p.label()?.to_string(), place))).collect()
}

/// The stamp a surface of `fa` carries for its equations.
pub fn equations_of(fa: &FileAnalysis) -> u64 {
    fa.equations_stamp().unwrap_or_else(|| fa.witnesses.content_fingerprint())
}

/// A digest of everything `fa` answers other files: every type question they
/// can ask of it (a member's return, what a slot holds, a name), with its
/// answer's system (`FileAnalysis::edge_answers`), and what those went on
/// without. A system is open in what the caller passes and in what other
/// files answer, so an edit to what a sub does with an argument moves it,
/// which a finished type (`…` before and after) would not show. Where that
/// does not say all, the file's equations are in it, and any edit moves it.
///
/// Solves the whole file: only a compare with another build of it pays that
/// (`ModuleIndex::record_surface_write`).
pub fn edge_digest(fa: &FileAnalysis) -> u64 {
    debug_assert!(!fa.bag_is_evicted(), "a bag-evicted analysis answers less than the file");
    crate::util::ghost_stats::count("surface.edge_digest");
    let _answer_memo = crate::model::witnesses::FoldMemoScope::enter_unless_open();
    let anonymous = anonymous_classes(fa);
    // An anonymous class's name is where it is written: its place among the
    // file's says which it is, and an edit that moves it leaves that alone.
    let mut nameless: Vec<&str> = anonymous.iter().copied().collect();
    nameless.sort_by_cached_key(|n| fa.symbols().named(n).next().map(|s| s.id));
    let spell = crate::model::witnesses::solver::stored::Spell { nameless: &nameless };
    let edge = fa.edge_answers(&spell);
    let equations = (!edge.as_ref().is_some_and(|e| e.whole)).then(|| equations_of(fa));
    let said = edge.map(|e| {
        let mut named = Vec::new();
        let mut unnamed: Vec<(String, String, u64)> = Vec::new();
        for (k, d) in e.keys {
            let Some(d) = d else { continue };
            match &k {
                crate::model::witnesses::ConclusionKey::Member { owner, name, aspect, .. } if anonymous.contains(owner.as_str()) => {
                    unnamed.extend(spell.name(owner).map(|o| (o, format!("{name} {aspect:?}"), d)));
                }
                _ => named.push((k, d)),
            }
        }
        unnamed.sort_unstable();
        (named, e.asked, e.ends, e.waits, unnamed)
    });
    // The object a constructor nobody wrote makes is put together by whoever
    // calls it, so no answer here says what this file has it do.
    use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
    let stated = fa.witnesses.all().iter().filter_map(|w| match (&w.attachment, &w.payload) {
        (WitnessAttachment::Member { owner, .. }, WitnessPayload::Constructs(c)) => Some((owner, c.shown())),
        _ => None,
    });
    let mut constructors: Vec<_> = stated.collect();
    constructors.sort_by_key(|(class, _)| *class);
    crate::model::witnesses::wire_hash(&(said, equations, constructors))
}

/// The classes the pack named for the file (`ANONYMOUS`), which have no
/// spelling another file could write (`is_linkage_visible`).
fn anonymous_classes(fa: &FileAnalysis) -> std::collections::HashSet<&str> {
    fa.symbols()
        .every()
        .filter(|s| matches!(s.kind, SymKind::Package | SymKind::Class) && s.flags.contains(crate::model::file_analysis::SymbolFlags::ANONYMOUS))
        .map(|s| s.name.as_str())
        .collect()
}

/// What two builds of one file are compared by.
#[derive(Debug, Clone, Copy)]
pub struct SurfaceMark {
    /// Everything the surface states but its equations.
    pub structure: u64,
    pub equations: u64,
    /// `edge_digest`, once a compare needed it.
    pub answers: Option<u64>,
}

impl SurfaceMark {
    pub fn of(s: &Surface, answers: Option<u64>) -> Self {
        SurfaceMark { structure: structure_fingerprint(s), equations: s.equations, answers }
    }

    /// Whether both state the same but for what their subs return, so a name
    /// means the same read through either.
    pub fn names_the_same(&self, other: &SurfaceMark) -> bool {
        self.structure == other.structure
    }

    /// Whether only the answers can say if the two show other files the same.
    pub fn turns_on_answers(&self, other: &SurfaceMark) -> bool {
        self.structure == other.structure && self.equations != other.equations
    }

    /// Whether both show other files the same. Answers one of them never
    /// worked out may have moved.
    pub fn shows_the_same(&self, other: &SurfaceMark) -> bool {
        self.structure == other.structure
            && (self.equations == other.equations || (self.answers.is_some() && self.answers == other.answers))
    }

    /// This mark, with the answers `before` had worked out for the same
    /// equations.
    pub(crate) fn keeping(self, before: &SurfaceMark) -> SurfaceMark {
        let same = self.structure == before.structure && self.equations == before.equations;
        SurfaceMark { answers: self.answers.or(before.answers.filter(|_| same)), ..self }
    }
}

impl Surface {
    /// Project `fa`'s surface. Runs right after `finalize_post_walk()` —
    /// the bag is present (return types resolve) and enrichment has NOT
    /// run (the surface is the file's OWN facts, never its imports').
    ///
    /// All field access routes through `surface_feed()` — the exhaustive
    /// classification gate that makes a new `FileAnalysis` field a compile
    /// error until its cross-file visibility is decided.
    pub fn project(fa: &FileAnalysis) -> Surface {
        Self::project_at(fa, SurfaceDepth::Solved)
    }

    /// How each sub and method another file can name ends (`local_ends`), by
    /// name and package. Held here because a copy whose bag is gone can no
    /// longer say it.
    pub fn callable_ends(&self) -> impl Iterator<Item = CallableEnds<'_>> {
        let callable = [SymKind::Sub, SymKind::Method].map(|k| crate::model::file_analysis::sym_kind_code(&k));
        let packaged = self.packages.iter().flat_map(|p| p.methods.iter().map(move |m| (m, Some(p.name.as_str()))));
        packaged
            .chain(self.free_methods.iter().map(|m| (m, None)))
            .filter(move |(m, _)| callable.contains(&m.kind))
            .filter_map(|(m, package)| Some(CallableEnds { name: &m.name, package, ends: m.ends? }))
    }

    /// `project` at `depth`.
    pub fn project_at(fa: &FileAnalysis, depth: SurfaceDepth) -> Surface {
        let solved = depth == SurfaceDepth::Solved;
        debug_assert!(!solved || !fa.bag_is_evicted(), "a surface solved from a bag-evicted analysis describes less than the file: take the stored one");
        // The projection asks one file about every callable in it: what those
        // answers share is worked out once.
        let _answer_memo = crate::model::witnesses::FoldMemoScope::enter_unless_open();
        let feed: crate::model::file_analysis::SurfaceFeed = fa.surface_feed();
        let mut by_pkg: std::collections::BTreeMap<String, PackageSurface> =
            std::collections::BTreeMap::new();
        let mut free_values: Vec<ValueSurface> = Vec::new();
        let mut free_methods: Vec<MethodSurface> = Vec::new();
        // One pass over the (few) HashKeyDef symbols instead of an
        // O(symbols) scan per sub — projection runs per registration.
        let hash_key_defs: Vec<&crate::model::file_analysis::Symbol> = feed
            .symbols
            .every()
            .filter(|s| {
                matches!(s.detail, crate::model::file_analysis::SymbolDetail::HashKeyDef { .. })
            })
            .collect();
        // Every package this file records facts about exists on the
        // surface even if it declares no callable members. One entry read
        // per package covers both projected lanes; the exhaustive
        // destructure is the per-package half of R1's classification gate
        // (`surface_feed.rs`) — a new `PackageFacts` field fails to
        // compile here until its cross-file visibility is decided.
        for (pkg, facts) in feed.packages.every() {
            let crate::model::file_analysis::PackageFacts {
                // ---- Cross-file-visible: projected below.
                parents,
                forwards,
                is_role,
                flavor,
                // ---- File-internal: shape THIS file's own answers, not
                // what another file observes of it.
                uses: _uses, // per-package plugin-trigger view; the `use` edges themselves ride `imports`
                framework: _framework, // framework return folds → `ret`; synthesized accessors are already `symbols`
                requires: _requires, // required names synthesize contract-marker Method symbols that already project
                dynamic_parents: _dynamic_parents, // honest-silence gate for this file's own diagnostics; resolvable edges ride `parents`
                blesses: _blesses, // class evidence for this file's own `@_` windows; what that does to returns rides `ret`
            } = facts;
            let entry = by_pkg.entry(pkg.clone()).or_insert_with(|| PackageSurface {
                name: pkg.clone(),
                ..Default::default()
            });
            // in the order Perl looks a method up in, which picks the callee
            entry.parents = Vec::with_capacity(parents.len());
            for p in parents {
                if !entry.parents.contains(p) {
                    entry.parents.push(p.clone());
                }
            }
            entry.forwards = forwards.clone();
            entry.is_role = *is_role;
            entry.flavor = flavor.bits();
        }
        // An anonymous class's minted name stands for where it is written:
        // neither it, nor what it declares, nor a value that may be one of
        // it is cross-file visible.
        let anonymous = anonymous_classes(fa);
        for sym in feed.symbols.every() {
            match sym.kind {
                // A `Module` symbol is a `use` line's: the file reads that
                // name (`imports`), and declares nothing under it.
                SymKind::Package | SymKind::Class => {
                    by_pkg.entry(sym.name.clone()).or_insert_with(|| PackageSurface {
                        name: sym.name.clone(),
                        ..Default::default()
                    });
                }
                SymKind::Sub | SymKind::Method | SymKind::Handler => {
                    // Cross-file-visible only: lexical subs aren't
                    // addressable outside their block, and no call reaches
                    // a declaration a later one replaced.
                    if matches!(
                        &sym.detail,
                        crate::model::file_analysis::SymbolDetail::Sub { lexical: true, .. }
                    ) || sym.flags.contains(crate::model::file_analysis::SymbolFlags::REPLACED)
                    {
                        continue;
                    }
                    let keys_of = |owner: HashKeyOwner| -> Vec<String> {
                        let mut ks: Vec<String> = hash_key_defs
                            .iter()
                            .filter(|s| {
                                if let crate::model::file_analysis::SymbolDetail::HashKeyDef {
                                    owner: ref o,
                                    ..
                                } = s.detail
                                {
                                    o.found_by(&owner)
                                } else {
                                    false
                                }
                            })
                            .map(|s| s.name.clone())
                            .collect();
                        ks.sort_unstable();
                        ks.dedup();
                        ks
                    };
                    let hash_keys = keys_of(HashKeyOwner::Sub {
                        package: sym.package.clone(),
                        name: sym.name.clone(),
                    });
                    let input_keys = keys_of(HashKeyOwner::input_of(sym, &fa.namespace_ranges));
                    let m = MethodSurface {
                        name: sym.name.clone(),
                        kind: crate::model::file_analysis::sym_kind_code(&sym.kind),
                        arity: sym
                            .stated_param_arity()
                            .map(|a| (a.total, a.required, a.variadic)),
                        hash_keys,
                        input_keys,
                        names: names_of(sym),
                        ends: (solved && !sym.flags.contains(crate::model::file_analysis::SymbolFlags::BODILESS))
                            .then(|| feed.analysis.local_ends(sym.id)),
                    };
                    match sym.package.clone() {
                        // Package-less callables (C free functions, subs in
                        // packageless scripts) are cross-file-visible too —
                        // for C they're MOST of the surface.
                        None => free_methods.push(m),
                        Some(pkg) => {
                            by_pkg
                                .entry(pkg.clone())
                                .or_insert_with(|| PackageSurface {
                                    name: pkg,
                                    ..Default::default()
                                })
                                .methods
                                .push(m);
                        }
                    }
                }
                SymKind::Variable | SymKind::Field | SymKind::Enumerator | SymKind::HashKeyDef => {
                    // Cross-file-visible values: the C-linkage file-scope
                    // gate OR class content (fields / named-enum constants /
                    // instance slots reachable via member access).
                    if !((sym.kind != SymKind::HashKeyDef && feed.analysis.is_linkage_visible(sym))
                        || feed.analysis.symbol_is_class_content(sym))
                    {
                        continue;
                    }
                    let v = ValueSurface {
                        name: sym.name.clone(),
                        kind: crate::model::file_analysis::sym_kind_code(&sym.kind),
                    };
                    match sym.package.clone() {
                        Some(pkg) => {
                            by_pkg
                                .entry(pkg.clone())
                                .or_insert_with(|| PackageSurface {
                                    name: pkg,
                                    ..Default::default()
                                })
                                .values
                                .push(v);
                        }
                        None => free_values.push(v),
                    }
                }
                _ => {}
            }
        }
        by_pkg.retain(|name, _| !anonymous.contains(name.as_str()));
        let mut packages: Vec<PackageSurface> = by_pkg.into_values().collect();
        let sort_values = |vs: &mut Vec<ValueSurface>| {
            vs.sort_by(|a, b| (&a.name, a.kind).cmp(&(&b.name, b.kind)));
            vs.dedup_by(|a, b| a.name == b.name && a.kind == b.kind);
        };
        // Duplicate names collapse only when FULLY equal (rw accessor
        // pairs). Name-only dedup would hide a contract edit to the
        // shadowed duplicate — Perl dispatches the LAST definition, so a
        // change to either must flip equality. Stable sort keeps builder
        // order among name-equal entries: deterministic per source.
        let sort_methods = |ms: &mut Vec<MethodSurface>| {
            ms.sort_by(|a, b| (&a.name, a.kind).cmp(&(&b.name, b.kind)));
            ms.dedup();
        };
        for p in &mut packages {
            sort_methods(&mut p.methods);
            sort_values(&mut p.values);
        }
        sort_values(&mut free_values);
        sort_methods(&mut free_methods);
        let mut sorted_uses = fa.used_identities();
        sorted_uses.sort_unstable();
        let mut imports: Vec<String> = feed
            .imports
            .iter()
            .map(|i| i.module_name.clone())
            .chain(feed.plugin_loads.iter().map(|f| f.name.clone()))
            .collect();
        imports.sort_unstable();
        imports.dedup();
        let mut maybe_loaded: Vec<_> =
            feed.imports.iter().filter(|i| i.runs != crate::model::file_analysis::LoadRuns::Always).map(|i| (i.module_name.clone(), i.runs)).collect();
        maybe_loaded.sort_unstable();
        maybe_loaded.dedup();
        let mut brought: Vec<_> = feed
            .imports
            .in_own_scopes()
            .map(|i| {
                let (module, names) = i.brings();
                ImportSurface {
                    package: i.package.clone(),
                    module: module.to_string(),
                    empty_import: i.empty_import,
                    names: names.to_vec(),
                    cleaned: feed.imports.cleaned_of(&i).cloned().collect(),
                }
            })
            .collect();
        // Stable: where two lines bring one name, the later wins.
        brought.sort_by(|a, b| a.package.cmp(&b.package));
        brought.dedup();
        let mut file_loads: Vec<_> =
            feed.file_loads.iter().map(|l| (l.path.clone(), l.package.clone(), l.runs)).collect();
        file_loads.sort_unstable();
        file_loads.dedup();
        let mut computed_subs: Vec<_> = feed.computed_subs.iter().map(|s| ComputedSubSurface { fills: s.fills().to_string(), unplaced: s.is_unplaced(), name: s.name.clone(), by: s.by }).collect();
        computed_subs.sort_unstable();
        computed_subs.dedup();
        // Resolved here rather than carried on the fact: `project` runs on the
        // WHOLE analysis before any eviction (`workspace_parts` /
        // `prepare_pack_parts` own that ordering), so the bag is present and
        // this needs no second copy of the answer to keep in sync.
        let mut loader_shapes: Vec<(String, crate::model::file_analysis::ConfigSlot, InferredType)> = feed
            .plugin_loads
            .iter()
            .filter_map(|f| {
                let config = f.config.as_ref()?;
                let t = fa.expr_type_whole(config.at, None)?;
                Some((f.name.clone(), config.to.clone(), despan(&t)))
            })
            .collect();
        loader_shapes
            .sort_by(|a, b| (&a.0, &a.1, format!("{:?}", a.2)).cmp(&(&b.0, &b.1, format!("{:?}", b.2))));
        loader_shapes.dedup();
        let sorted = |v: &[String]| {
            let mut v = v.to_vec();
            v.sort_unstable();
            v.dedup();
            v
        };
        let plugin_bridges = fa.bridge_classes();
        // The same mint the rows and the index feeds read: candidates, each
        // keyed to the package it would land in.
        let mint = fa.gated_candidates();
        let mut gated: Vec<GatedSurface> = mint
            .symbols
            .iter()
            .map(|sym| GatedSurface {
                package: sym.package.clone(),
                member: MethodSurface {
                    name: sym.name.clone(),
                    kind: crate::model::file_analysis::sym_kind_code(&sym.kind),
                    arity: None,
                    hash_keys: Vec::new(),
                    input_keys: Vec::new(),
                    names: Vec::new(),
                    ends: None,
                },
                returns: mint.witnesses.iter().find_map(|w| match (&w.attachment, &w.payload) {
                    (
                        crate::model::witnesses::WitnessAttachment::Symbol(id),
                        crate::model::witnesses::WitnessPayload::InferredType(t),
                    ) if *id == sym.id => Some(despan(t.handed_on())),
                    _ => None,
                }),
            })
            .collect();
        gated.sort_by(|a, b| {
            (&a.package, &a.member.name, a.member.kind).cmp(&(&b.package, &b.member.name, b.member.kind))
        });
        gated.dedup();
        let mut macros: Vec<MacroSurface> = feed
            .macro_defs
            .iter()
            .map(|m| MacroSurface {
                name: m.name.clone(),
                params: m.params.clone(),
                body: m.body.clone(),
                guards: m.guards.clone(),
            })
            .collect();
        macros.sort_by(|a, b| (&a.name, &a.guards).cmp(&(&b.name, &b.guards)));
        macros.dedup();
        let mut includes: Vec<String> =
            feed.include_directives.iter().map(|d| d.raw.clone()).collect();
        includes.sort_unstable();
        includes.dedup();
        let mut export_tags: Vec<(String, Vec<String>)> = feed
            .export_tags
            .iter()
            .map(|(tag, members)| (tag.clone(), sorted(members)))
            .collect();
        export_tags.sort_by(|a, b| a.0.cmp(&b.0));
        Surface {
            packages,
            free_values,
            free_methods,
            macros,
            includes,
            imports,
            maybe_loaded,
            file_loads,
            computed_subs,
            unread_exports: *feed.unread_exports,
            brought,
            uses: sorted_uses,
            prototypes: {
                let mut prototypes = feed.prototypes.to_vec();
                prototypes.sort_unstable();
                prototypes
            },
            exports: sorted(feed.export),
            exports_ok: sorted(feed.export_ok),
            loader_shapes,
            export_tags,
            reexports: sorted(feed.reexport_modules),
            plugin_bridges,
            gated,
            rails: {
                let mut rails = feed.rails.to_vec();
                rails.sort_unstable();
                rails
            },
            equations: equations_of(fa),
        }
    }
}

/// Strip file-internal identities out of an `InferredType` so the surface
/// value is position-independent. The one offender is `CodeRef`'s
/// `return_edge`: an `Expr(span)` (or any other file-internal attachment)
/// shifts on unrelated edits AND is meaningless to another file — only the
/// `Member` edge is both stable and cross-file-resolvable. Container
/// variants recurse.
pub(crate) fn despan(t: &InferredType) -> InferredType {
    use crate::model::witnesses::{MemberAspect, WitnessAttachment};
    let despanned = t.rewrite(
        &crate::model::file_analysis::Unordered,
        &mut |t| match t {
            InferredType::CodeRef { return_edge: Some(Returns::At(WitnessAttachment::Member { aspect: MemberAspect::Returns | MemberAspect::Beneath(_), .. })) } => None,
            InferredType::CodeRef { return_edge: Some(Returns::At(_)) } => Some(InferredType::CodeRef { return_edge: None }),
            InferredType::RefTagOf { .. } => Some(InferredType::String),
            _ => None,
        },
        &mut |_| None,
    );
    despanned.unwrap_or_else(|| t.clone())
}

/// The verdict `FreshnessIndex::record` hands back — what a rebuild of one
/// file means for everyone else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceVerdict {
    /// First sighting — no prior surface to compare (startup registration).
    FirstSeen,
    /// Surface equal: a body edit / reformat / comment. NOTHING cross-file
    /// changed — consumers stay fresh, the walk stops here.
    Unchanged,
    /// Cross-file-visible change — `dirty_consumers` names who must
    /// re-enrich.
    Changed,
}

/// What one file reads of others: the files that declare a name, or those
/// that declare a subclass of it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Read {
    Name(String),
    Below(String),
}

impl Read {
    fn name(&self) -> &str {
        match self {
            Read::Name(n) | Read::Below(n) => n,
        }
    }
}

/// What the index retains per file: enough to answer "did the surface
/// change?" (the fingerprint) and "who reads this file?"
/// (the names it is read under) — NOT the surface itself. Full surfaces resident
/// for every indexed file would rebuild the payload the eviction axes
/// stripped (cpp macro BODIES ride the surface); persistence of full
/// surfaces belongs to the warm-start blob, not this index.
struct SurfaceRecord {
    /// Names what the file shows: its surface's fingerprint when that last
    /// changed, kept by every later build that shows the same.
    fingerprint: u64,
    /// The build the next one is compared with.
    mark: SurfaceMark,
    /// What the file is read as (`FreshnessIndex::reached_by`).
    reached_by: Vec<Read>,
    /// Names the LAST re-record dropped (renamed/deleted packages).
    /// Consumers of a departed name are exactly the ones its removal
    /// breaks, so the dirty walk seeds from `reached_by ∪ stale_reached_by`
    /// until the next re-record replaces the set.
    stale_reached_by: Vec<Read>,
}

/// The value `FreshnessIndex` names a surface by.
pub fn surface_fingerprint(s: &Surface) -> u64 {
    crate::model::witnesses::wire_hash(&(structure_fingerprint(s), s.equations))
}

/// Everything `s` states but its equations.
///
/// `DefaultHasher::new()` is fixed-key and therefore stable across
/// processes — it is `RandomState` that is seeded per process — so a warm
/// lane recording a persisted surface computes the value the cold lane did.
///
/// Streams the serialization straight into the hasher: record() runs per
/// keystroke on open docs, so no intermediate buffer.
fn structure_fingerprint(s: &Surface) -> u64 {
    use std::hash::Hasher;
    struct HashWriter(std::collections::hash_map::DefaultHasher);
    impl std::io::Write for HashWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.write(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut w = HashWriter(std::collections::hash_map::DefaultHasher::new());
    // Every field but `uses` and `equations`; a new one is named here or does not compile.
    let Surface {
        packages, free_values, free_methods, macros, includes, imports, maybe_loaded, brought, file_loads, computed_subs, unread_exports, uses: _, prototypes, exports, exports_ok, loader_shapes,
        export_tags, reexports, plugin_bridges, gated, rails, equations: _,
    } = s;
    let _ = bincode::serialize_into(
        &mut w,
        &(
            (packages, free_values, free_methods, macros, includes, imports, file_loads, exports, exports_ok, loader_shapes),
            (prototypes, brought, computed_subs, unread_exports, export_tags, reexports, plugin_bridges, gated, rails, maybe_loaded),
        ),
    );
    w.0.finish()
}

/// The freshness engine (`docs/adr/storage-engine.md`): per-file
/// surface records + a name-keyed reverse-dependency index. The
/// dependency edge is DECLARED
/// by the consumer's own surface — file F depends on every name in its
/// imports ∪ parents ∪ bridges — and the dirty walk is provider-name →
/// consumers, transitive with a seen-set (C's change dirties B extends C,
/// which dirties A importing B, because A's enrichment reads through B).
#[derive(Default)]
pub struct FreshnessIndex {
    surfaces: dashmap::DashMap<std::path::PathBuf, SurfaceRecord>,
    /// what is read → consumer paths.
    consumers: dashmap::DashMap<Read, std::collections::HashSet<std::path::PathBuf>>,
    /// consumer path → what it last declared edges to
    /// (the removal half — edges must not accumulate across re-records).
    deps_of: dashmap::DashMap<std::path::PathBuf, Vec<Read>>,
    /// Monotone count of MUTATING writes (Changed/FirstSeen records and
    /// removes, and a record that moves the names it reads; any other
    /// Unchanged record touches nothing and doesn't count).
    /// One leg of the enrichment-key memo's validity epoch: any freshness
    /// mutation funnels through `record`/`remove` by construction, so the
    /// bump cannot be forgotten at a call site.
    writes: std::sync::atomic::AtomicU64,
}

impl FreshnessIndex {
    /// Names `s` DEPENDS on: its imports, the classes it uses, every
    /// package's parents, and the classes its plugins bridge onto; and the
    /// subclasses of its own packages, because a call on a method's own
    /// receiver runs their overrides.
    fn deps(s: &Surface) -> Vec<Read> {
        let mut deps: Vec<Read> = s.imports.iter().chain(&s.uses).chain(&s.plugin_bridges).cloned().map(Read::Name).collect();
        for p in &s.packages {
            deps.push(Read::Below(p.name.clone()));
            deps.extend(p.parents.iter().cloned().map(Read::Name));
        }
        deps.sort_unstable();
        deps.dedup();
        deps
    }

    /// What a file that reads `s` reads it as: each of its packages, and a
    /// subclass of each class they extend, which that class's own readers
    /// read through it.
    fn reached_by(s: &Surface) -> Vec<Read> {
        let mut reached: Vec<Read> = Vec::new();
        for p in &s.packages {
            reached.push(Read::Name(p.name.clone()));
            for parent in &p.parents {
                reached.extend([Read::Name(parent.clone()), Read::Below(parent.clone())]);
            }
        }
        reached.sort_unstable();
        reached.dedup();
        reached
    }

    /// Whom `path` reads now. Its own surface can stand while this moves (a
    /// body that calls one more class), so no verdict gates it.
    fn record_deps(&self, path: &std::path::Path, new: Vec<Read>) {
        let old = self.deps_of.get(path).map(|d| d.clone()).unwrap_or_default();
        if old == new && self.deps_of.contains_key(path) {
            return;
        }
        self.writes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        for gone in old.iter().filter(|d| new.binary_search(d).is_err()) {
            if let Some(mut set) = self.consumers.get_mut(gone) {
                set.remove(path);
            }
        }
        for dep in &new {
            self.consumers.entry(dep.clone()).or_default().insert(path.to_path_buf());
        }
        self.deps_of.insert(path.to_path_buf(), new);
    }

    /// Record `path`'s freshly-built surface, compared by `mark`; maintain
    /// its outgoing edges; return what changed. Call with the WHOLE
    /// analysis's projection at registration/rebuild time.
    pub fn record(&self, path: &std::path::Path, surface: &Surface, mark: SurfaceMark) -> SurfaceVerdict {
        self.record_deps(path, Self::deps(surface));
        let verdict = match self.surfaces.get_mut(path) {
            None => SurfaceVerdict::FirstSeen,
            Some(mut old) if old.mark.shows_the_same(&mark) => {
                old.mark = mark.keeping(&old.mark);
                SurfaceVerdict::Unchanged
            }
            Some(_) => SurfaceVerdict::Changed,
        };
        if verdict != SurfaceVerdict::Unchanged {
            self.writes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let reached_by = Self::reached_by(surface);
            let stale_reached_by: Vec<Read> = match self.surfaces.get(path) {
                Some(old) => old
                    .reached_by
                    .iter()
                    .filter(|n| reached_by.binary_search(n).is_err())
                    .cloned()
                    .collect(),
                None => Vec::new(),
            };
            self.surfaces.insert(
                path.to_path_buf(),
                SurfaceRecord { fingerprint: surface_fingerprint(surface), mark, reached_by, stale_reached_by },
            );
        }
        verdict
    }

    /// What the next build of `path` is compared with.
    pub fn mark_of(&self, path: &std::path::Path) -> Option<SurfaceMark> {
        self.surfaces.get(path).map(|r| r.mark)
    }

    /// The build recorded for `path` answers `mark.answers`: worked out late,
    /// so dropped if another build took its place meanwhile.
    pub fn learn_answers(&self, path: &std::path::Path, mark: &SurfaceMark) {
        if let Some(mut r) = self.surfaces.get_mut(path) {
            r.mark = r.mark.keeping(mark);
        }
    }

    /// The last-recorded fingerprint for `path` — the enrichment overlay's
    /// validity key half (a consumer's enriched copy is valid only while
    /// its own AND every dep's fingerprint stand).
    pub fn fingerprint_of(&self, path: &std::path::Path) -> Option<u64> {
        self.surfaces.get(path).map(|r| r.fingerprint)
    }

    /// Each provider name `path` last declared an edge to (sorted, deduped):
    /// the other half of the overlay key, since enrichment reads exactly
    /// these providers' surfaces. Handed out by reference: a file of a
    /// thousand packages has thousands, and a walk keeps only the new ones.
    pub fn for_each_dep_name(&self, path: &std::path::Path, mut f: impl FnMut(&str)) {
        for d in self.deps_of.get(path).iter().flat_map(|deps| deps.iter()) {
            match d {
                Read::Name(n) => f(n),
                Read::Below(_) => {}
            }
        }
    }

    /// Records held and a heap estimate in bytes: the path, name and
    /// collection bytes the three maps own, not allocator slack. A
    /// diagnostic for how much every tier's records cost resident.
    pub fn heap_estimate(&self) -> (usize, usize) {
        use std::mem::size_of;
        let path = |p: &std::path::Path| p.as_os_str().len() + size_of::<std::path::PathBuf>();
        let names = |v: &[Read]| v.iter().map(|n| n.name().len() + size_of::<Read>()).sum::<usize>();
        let mut bytes = 0;
        for r in self.surfaces.iter() {
            bytes += path(r.key()) + size_of::<SurfaceRecord>() + names(&r.reached_by) + names(&r.stale_reached_by);
        }
        for d in self.deps_of.iter() {
            bytes += path(d.key()) + size_of::<Vec<Read>>() + names(d.value());
        }
        for c in self.consumers.iter() {
            bytes += c.key().name().len() + size_of::<Read>() + c.value().iter().map(|p| path(p)).sum::<usize>();
        }
        (self.surfaces.len(), bytes)
    }

    /// The mutating-write count — see the `writes` field.
    pub fn write_count(&self) -> u64 {
        self.writes.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Drop a deleted file's record and edges.
    pub fn remove(&self, path: &std::path::Path) {
        self.writes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.surfaces.remove(path);
        if let Some((_, deps)) = self.deps_of.remove(path) {
            for d in deps {
                if let Some(mut set) = self.consumers.get_mut(&d) {
                    set.remove(path);
                }
            }
        }
    }

    /// The packages `path` fills (`deps` reads below each), and what the
    /// record before was reached by and this one dropped.
    pub fn filled_by(&self, path: &std::path::Path) -> Vec<String> {
        let now = self.deps_of.get(path);
        let now = now.iter().flat_map(|deps| deps.iter()).filter(|d| matches!(d, Read::Below(_)));
        let dropped = self.surfaces.get(path);
        let dropped = dropped.iter().flat_map(|r| r.stale_reached_by.iter()).filter(|r| matches!(r, Read::Name(_)));
        now.chain(dropped).map(|r| r.name().to_string()).collect()
    }

    /// The transitive dirty closure after `changed_path`'s surface changed:
    /// every file whose enrichment can observe it, walked provider-name →
    /// consumers with a seen-set (bounded, cycle-safe). The changed file
    /// itself is NOT in the set (its own rebuild triggered this).
    pub fn dirty_consumers(
        &self,
        changed_path: &std::path::Path,
    ) -> std::collections::HashSet<std::path::PathBuf> {
        let mut dirty: std::collections::HashSet<std::path::PathBuf> = Default::default();
        let mut frontier: Vec<Read> = match self.surfaces.get(changed_path) {
            // stale_reached_by too: a RENAMED/DELETED package's consumers are
            // exactly the ones its departure broke.
            Some(r) => {
                r.reached_by.iter().chain(r.stale_reached_by.iter()).cloned().collect()
            }
            None => return dirty,
        };
        let mut seen_names: std::collections::HashSet<Read> = frontier.iter().cloned().collect();
        while let Some(name) = frontier.pop() {
            let Some(consumers) = self.consumers.get(&name) else { continue };
            for c in consumers.iter() {
                if c == changed_path || !dirty.insert(c.clone()) {
                    continue;
                }
                // A dirty consumer's own names propagate: its enriched
                // result feeds the files that read IT.
                if let Some(r) = self.surfaces.get(c.as_path()) {
                    for p in &r.reached_by {
                        if seen_names.insert(p.clone()) {
                            frontier.push(p.clone());
                        }
                    }
                }
            }
        }
        dirty
    }
}

/// What a build shows other files, its answers worked out: two are equal
/// where a record of one after the other reads Unchanged.
#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct Shown {
    pub surface: Surface,
    pub mark: SurfaceMark,
}

#[cfg(test)]
impl Shown {
    pub fn of(fa: &FileAnalysis) -> Shown {
        let surface = Surface::project(fa);
        let mark = SurfaceMark::of(&surface, Some(edge_digest(fa)));
        Shown { surface, mark }
    }
}

#[cfg(test)]
impl std::ops::Deref for Shown {
    type Target = Surface;
    fn deref(&self) -> &Surface {
        &self.surface
    }
}

#[cfg(test)]
impl PartialEq for Shown {
    fn eq(&self, other: &Self) -> bool {
        self.mark.shows_the_same(&other.mark)
    }
}

#[cfg(test)]
#[path = "surface_tests.rs"]
mod tests;
