//! The FileAnalysis → Surface classification gate.
//!
//! `surface_feed` destructures EVERY `FileAnalysis` field — no `..` rest
//! pattern — so a new field is a compile error HERE until its Surface fate
//! is decided: bind it into the feed (cross-file-visible → project it in
//! `Surface::project`, with an equality-net arm in `surface_tests.rs`) or
//! discard it under the group whose stated reason covers it. This is the
//! compiler-enforced half of R1 (`docs/adr/storage-engine.md`); the
//! equality-net tests remain the Surface-side half.

use super::*;

/// Everything `Surface::project` reads, borrowed from one `FileAnalysis`.
/// Field reads go through the named borrows. The `analysis` handle exists
/// ONLY for the derived queries whose conclusions land in projected values
/// (`is_linkage_visible`,
/// `symbol_is_class_content`, `gated_candidates`, `bridge_classes`) — never for direct field access, which would
/// bypass the classification gate.
pub struct SurfaceFeed<'a> {
    pub symbols: &'a SymbolTable,
    pub packages: &'a PackageTable,
    pub imports: &'a ImportTable,
    pub file_loads: &'a [FileLoad],
    pub computed_subs: &'a [ComputedSub],
    pub unread_exports: &'a UnreadExports,
    pub plugin_loads: &'a [PluginLoadFact],
    pub prototypes: &'a [PrototypeRow],
    pub export: &'a [String],
    pub export_ok: &'a [String],
    pub export_tags: &'a HashMap<String, Vec<String>>,
    pub reexport_modules: &'a [String],
    pub rails: &'a [Rail],
    pub macro_defs: &'a [MacroDef],
    pub include_directives: &'a [IncludeDirective],
    /// Derived-query handle — see the struct doc for its narrow license.
    pub analysis: &'a FileAnalysis,
}

impl FileAnalysis {
    /// Classify every field for `Surface::project`. Exhaustive by
    /// construction: adding a `FileAnalysis` field fails to compile here
    /// until the author decides whether it is cross-file-visible.
    pub fn surface_feed(&self) -> SurfaceFeed<'_> {
        let Self {
            // ---- Cross-file-visible: bound into the feed and projected.
            // The whole symbol axis — declarations, their name/scope
            // indices, their baseline and eviction flag; the feed carries
            // the declarations.
            symbols,
            // Per-package entry: `parents`/`is_role` project; its
            // file-internal lanes are classified where it is read —
            // `Surface::project` destructures `PackageFacts` exhaustively,
            // so a new per-package fact is a compile error there.
            packages,
            imports,
            prototypes:
                PrototypeFacts {
                    declared: prototypes,
                    calls: _calls,         // which prototypes this file asks others for
                    read_with: _read_with, // others' prototypes; what they change here shows in the facts read
                },
            export,
            export_ok,
            export_tags,
            file_loads,
            computed_subs,
            unread_exports,
            reexport_modules,
            // A reader compares what it read of them, solved
            // (`index/sub_needs.rs`), so an edit that changes no need it
            // reads is not a change to it.
            sub_needs: _sub_needs,

            // The pack and plugin lanes, destructured exhaustively for the
            // same reason the outer struct is: a new pack/plugin fact is a
            // compile error here until its Surface fate is decided.
            pack:
                PackFacts {
                    macro_defs,
                    include_directives,
                    // File-internal pack lanes: read LIVE from the
                    // provider's re-registered analysis per query.
                    import_rows: _import_rows, // editing aid, not cross-file-visible
                    import_template: _import_template, // pack-wide convention
                    native_type_spellings: _native_type_spellings, // pack-wide convention
                    class_named_rails: _class_named_rails, // overlay-wide convention
                    preamble_end: _preamble_end, // an editing aid
                    members_are_package_bound: _members_are_package_bound, // pack-wide convention
                    doc_mentions: _doc_mentions, // a file-local lint fact
                    specializes: _specializes,       // family edges; the file re-registers on its own rebuild even when Unchanged
                    use_rows: _use_rows,                   // this file's OWN spelling table: what its spellings mean, never what another file sees
                    qualified_spellings: _qualified_spellings, // same: how THIS file spells classes
                    names: _names,                   // language-wide convention, identical across the language's files
                    template_params: _template_params, // instantiation substitution reads the provider live
                    include_closure: _include_closure, // this file's OWN visibility ranking key; its freshness lane is the closure dep-stamp (`closure_stamp`)
                    domain_sites: _domain_sites,     // raw sites; domains resolve live at query time
                    moved_from: _moved_from,         // own-file use-after-move input
                    control_regions: _control_regions, // own-file straight-line gate spans
                    param_regions: _param_regions,   // own-file parameter-region spans
                    probe_regions: _probe_regions,   // own-file existence-probe spans
                    file_module: _file_module,       // the namespace this file's classes join: projected through their identities
                },
            plugin:
                PluginFacts {
                    namespaces: _plugin_namespaces, // projected as the classes they bridge to (`bridge_classes`)
                    loads: plugin_loads,
                    rails,
                    diagnostics: _plugin_diagnostics, // own-file diagnostics presentation
                    check_sites: _check_sites,        // own-file matches asked about when warnings are shown
                    gated_emissions: _gated_emissions, // projected as candidates through the derived-query handle (`gated_candidates`), the mint the rows read
                    receiver_owners: _receiver_owners, // own-file expression spans a reader's view settles; the handlers they own are candidates by name
                    meta_methods: _meta_methods,     // baked registry union — identical for every file under one plugin set, so it is a property of the PLUGIN FINGERPRINT (which already hard-clears the cache), never of this file's cross-file surface
                },

            // ---- Projection inputs consumed through the derived-query
            // handle: their cross-file-visible conclusions land in
            // projected values, so an edit that changes what a consumer
            // can observe changes the projection.
            scopes: _scopes,                     // linkage-visibility gate + the return-type scope walk → `values`/`ret`
            witnesses: _witnesses,               // return-type resolution → `MethodSurface::ret`

            // ---- File-internal use-sites and span tables. Cross-file
            // readers (refs_to, groups, diagnostics scans) reach these
            // LIVE through the current analysis per query; no consumer
            // bakes them into cached enrichment, so freshness needs no
            // Surface edge for them.
            refs: _refs,                         // the whole reference axis — use-sites, their indices, their baseline and eviction flag
            fold_ranges: _fold_ranges,
            unreadable: _unreadable, // where this file fails to parse; no other file reads it
            ignores: _ignores, // which of this file's own findings it hides
            namespace_ranges: _namespace_ranges, // where this file's own code and spellings sit; its classes' identities already carry the namespace
            name_guards: _name_guards,           // own-file, for the unknown-name hints
            guard_sites: _guard_sites,           // own-file narrowing diagnostics
            arrow_deref_sites: _arrow_deref_sites, // own-file deref diagnostics
            reassigned_vars: _reassigned_vars, // own-file shape trust gate
            flow_edges: _flow_edges,             // own-file value provenance
            writes_unnamed_slots: _writes_unnamed_slots, // as `unrowed_attachment_names`: says of the evicted bag what no row does
            unrowed_attachment_names: _unrowed_attachment_names, // derived residency digest for the consult pre-filter; changes only when the bag/tables it derives from change, so it carries no Surface edge of its own

            // ---- Consumer-side / own-file enrichment inputs and local
            // policy state: they shape THIS file's answers, not what
            // another file's cached state observes of this file.
            provisional_dispatches: _provisional_dispatches, // this file's call-site candidates; foreign readers resolve them live
            loader_config_params: _loader_config_params, // callee markers joined by this file's OWN enrichment
            type_provenance: _type_provenance,   // read-only debugging aid (`--dump-package`)
            containers: _containers, // as `column_keyed_verbs`
            column_keyed_verbs: _column_keyed_verbs, // baked from the plugin registry, not this file's source; the plugin fingerprint owns invalidation
            language: _language,                 // the origin's serving-language identity; `resolve()` reads it live per query, never baked into a consumer's cached state
            lib_roots: _lib_roots,               // `use lib` changes what THIS file sees of @INC, never what a consumer sees of this file
            origin: _origin,                     // where the file is, which the consumer keys it by already
            referenced_identities: _referenced_identities, // what THIS file asks the dependency tier for, never what a consumer sees of it
            referenced_free_names: _referenced_free_names, // likewise
            dynamic_dispatch_sites: _dynamic_dispatch_sites, // heatmap soundness counter, read live
            attr_projections: _attr_projections, // grouping metadata for live rename/reference queries; every member is a synthesized symbol already projected

            // ---- Residency / lifecycle bookkeeping — no semantics.
            bag_evicted: _bag_evicted,
            degraded: _degraded,
            use_map_pins: _use_map_pins, // sessional memo of a projection over the tables above
            base_witness_count: _base_witness_count,
            equations_stamp: _equations_stamp, // stamps stored rows; the deps' surface carries its own
            instance: _instance, // sessional copy identity, not content

            // ---- Derived indices, rebuilt from the tables above.
            export_lookup: _export_lookup,
        } = self;
        SurfaceFeed {
            symbols,
            packages,
            imports,
            plugin_loads,
            prototypes,
            export,
            export_ok,
            export_tags,
            file_loads,
            computed_subs,
            unread_exports,
            reexport_modules,
            rails,
            macro_defs,
            include_directives,
            analysis: self,
        }
    }
}
