//! FileAnalysis lifecycle: construction, eviction, index building,
//! post-walk finalization, and the heap-estimate probe.

use super::*;

/// How much of a resident index copy survives the registration strip.
///
/// The evictable axes are a **ladder, not a set of independent switches**:
/// every tier that drops the row axes drops the witness bag too. That was
/// previously carried as `evict_axes(strip_bag, strip_rows)`, whose fourth
/// combination — rows dropped, bag kept — no tier wants and nothing
/// prevented. It is not a crash if someone writes it: `bag_present` hands
/// back a copy whose symbols were evicted, and every consumer that reads
/// both (cross-file import enrichment walks `symbols` off a bag view) reads
/// absence-by-eviction as absence-in-fact. A silently smaller answer.
///
/// The ladder is not invented here — the callers already computed it by
/// hand, as `let strip_rows = strip_bag && rows_ok`. This lifts that
/// conjunction out of an expression and into the type, so the illegal
/// pairing has no spelling.
///
/// Ordered widest-to-narrowest; a new axis extends the narrow end (and
/// `is_fully_resident`), never adds a flag.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Residency {
    /// Nothing evicted — open docs, degraded files.
    Whole,
    /// Witness bag dropped; refs and symbols kept. The @INC tier, whose
    /// copies the MRO existence walks hammer for symbols.
    RowsOnly,
    /// Bag AND both row axes dropped. The workspace/pack tier once the blob
    /// and its rows are persisted and can rehydrate.
    Skeleton,
}

impl Residency {
    /// The strip a persisting tier wants: bag-only until the rows are
    /// safely on disk.
    ///
    /// This is the one place the "rows only once the blob can rehydrate
    /// them" rule is written. `rows_ok` false is exactly `RowsOnly` — never
    /// the rows-without-bag combination, which the type cannot express.
    pub fn for_strip(rows_ok: bool) -> Self {
        if rows_ok {
            Residency::Skeleton
        } else {
            Residency::RowsOnly
        }
    }
}

impl FileAnalysis {
    /// Create a new FileAnalysis with indices built from the raw tables.
    /// `finalize_post_walk` runs on the builder path to seal baseline
    /// counts and resolve text-based MCB; hand-crafted test FAs skip it
    /// and push witnesses directly.
    pub fn new(parts: FileAnalysisParts) -> Self {
        let FileAnalysisParts {
            scopes,
            symbols,
            refs,
            ref_delegates,
            fold_ranges,
            unreadable,
            ignores,
            prototypes,
            imports,
            packages,
            pack,
            plugin,
            export,
            export_ok,
            export_tags,
            reexport_modules,
            lib_roots,
            file_loads,
            computed_subs,
            unread_exports,
            name_guards,
            type_provenance,
            namespace_ranges,
            mut witnesses,
            provisional_dispatches,
            guard_sites,
            sub_needs,
            arrow_deref_sites,
            attr_projections,
            reassigned_vars,
            column_keyed_verbs,
            containers,
            dynamic_dispatch_sites,
            loader_config_params,
            flow_edges,
        } = parts;
        witnesses.rebuild_index();
        let mut fa = FileAnalysis {
            instance: AnalysisInstance::default(),
            pack,
            plugin,
            scopes,
            symbols,
            refs: RefTable::from_parts(refs, ref_delegates),
            fold_ranges,
            unreadable,
            ignores,
            prototypes,
            imports,
            namespace_ranges,
            packages,
            export,
            export_ok,
            export_tags,
            reexport_modules,
            lib_roots,
            file_loads,
            computed_subs,
            unread_exports,
            name_guards,
            origin: None,
            referenced_identities: Vec::new(),
            referenced_free_names: Vec::new(),
            type_provenance,
            witnesses,
            bag_evicted: false,
            base_witness_count: 0,
            equations_stamp: None,
            provisional_dispatches,
            guard_sites,
            sub_needs,
            arrow_deref_sites,
            attr_projections,
            reassigned_vars,
            column_keyed_verbs,
            containers,
            dynamic_dispatch_sites,
            loader_config_params,
            flow_edges,
            unrowed_attachment_names: Vec::new(),
            writes_unnamed_slots: false,
            degraded: false,
            use_map_pins: Default::default(),
            // Pack drivers re-stamp their id post-construction.
            language: super::default_language(),
            export_lookup: HashSet::new(),
        };
        fa.build_indices();
        (fa.referenced_identities, fa.referenced_free_names) = fa.mint_referenced_names();
        fa
    }

    /// Run the local-only method-call-binding resolution and seal
    /// baseline counts. Called by `builder::build` after the witness
    /// bag has been moved in.
    ///
    /// `Symbol(sym_id)` and `Member{owner, name}` return-type
    /// witnesses for every local Sub/Method are already in the bag —
    /// published by `Builder::write_back_sub_return_types` at the
    /// end of the worklist (single emission point for "this sub's
    /// return type is known"). Cross-file imports do not get a local
    /// mirror; they resolve lazily through `query_sub_return_type`.
    /// Drop the witness bag (the build-time type-inference scaffold) from this
    /// resident analysis. The full bag rides the on-disk blob, so this is
    /// lossless — a type query needing it rehydrates the exact persisted bag on
    /// demand (`docs/adr/memory-slice-2-lru.md`). Clears both the
    /// `Vec<Witness>` and its rebuilt index; refs, symbols and ref bindings all
    /// survive. Idempotent.
    ///
    /// What does NOT survive, and is easy to assume otherwise: a sub's RETURN
    /// TYPE. The fold's conclusion is published by
    /// `write_back_sub_return_types` as a `Member{..} -> Edge(Symbol(id))`
    /// witness — in the bag, by the "edges, not values" invariant, since
    /// materialising it into a field would be the parallel store the worklist
    /// rules forbid. There is no `return_types` field to fall back on. So
    /// evicting here means every cross-file "what does this sub return" costs a
    /// rehydrate, which is the whole reason enrichment's provider chase is
    /// dominated by `bag_present` (measured: ~400 witnesses moved per return-type
    /// query answered).
    pub(super) fn evict_witness_bag(&mut self) {
        self.witnesses.take_facts();
        self.bag_evicted = true;
        self.settle_bag(false);
    }

    /// True when `evict_witness_bag` stripped this copy's bag: an empty bag
    /// here means "on disk, not resident", not "no type facts".
    pub fn bag_is_evicted(&self) -> bool {
        self.bag_evicted
    }

    /// Strip the resident refs axis — the refs twin of `evict_witness_bag`.
    /// `RefTable::evict` drops the vec and every index over it in one place,
    /// so no index can survive its refs. Touches no other pinned field.
    /// Idempotent.
    pub(super) fn evict_refs(&mut self) {
        self.refs.evict();
    }

    /// True when `evict_refs` stripped this copy's refs: empty means "on
    /// disk, not resident", never "no references". Gates `refs_present`'s
    /// resident fast path (with `symbols_are_evicted` — the matcher reads
    /// both row axes); the rehydrate arm is mandatory, or eviction reads
    /// as absence.
    pub fn refs_are_evicted(&self) -> bool {
        self.refs.is_evicted()
    }

    /// Strip the resident symbols axis from an index copy whose blob +
    /// `syms` rows are persisted — the symbols twin of `evict_refs`.
    /// `SymbolTable::evict` drops the vec and every index over it in one
    /// place, so no index can survive its symbols. Lossless: the on-disk
    /// analysis keeps the full vec; enumeration (workspace/symbol) reads
    /// rows, detail reads rehydrate. Registration feeds were extracted
    /// BEFORE this runs. Touches no other pinned field
    /// (`export`/`export_ok`/`export_lookup` derive from export lists, not
    /// symbols, and stay). Idempotent.
    pub(super) fn evict_symbols(&mut self) {
        self.symbols.evict();
    }

    /// True when `evict_symbols` stripped this copy's symbols: empty means
    /// "on disk, not resident", never "no symbols".
    pub fn symbols_are_evicted(&self) -> bool {
        self.symbols.is_evicted()
    }

    /// Whole on EVERY evictable axis — the property `whole_present` gates
    /// on. New eviction axes extend THIS conjunction (and their `evict_*`
    /// setter), so multi-axis consumers stay whole-covered by construction
    /// instead of each spelling its own flag list.
    pub fn is_fully_resident(&self) -> bool {
        !self.bag_evicted && !self.refs.is_evicted() && !self.symbols.is_evicted()
    }

    /// The ONE speller of the strip. Every path that strips a copy (the
    /// registration tiers, the warm-stub decode, the narrow-axis loaders)
    /// routes here so a new eviction axis is added in exactly one place; the
    /// per-axis `evict_*` setters are private to the model, so no site
    /// outside it can spell a strip of its own.
    ///
    /// Takes a `Residency` rather than a pair of flags because the axes are
    /// a LADDER, not independent switches — see that type. The pair could
    /// spell "rows stripped, bag kept", which no tier wants and which would
    /// turn every `bag_present` consumer that also reads symbols into
    /// absence-by-eviction: a silently smaller answer, not a crash.
    pub fn evict_to(&mut self, level: Residency) {
        match level {
            Residency::Whole => {}
            Residency::RowsOnly => self.evict_witness_bag(),
            Residency::Skeleton => {
                self.evict_witness_bag();
                self.evict_refs();
                self.evict_symbols();
            }
        }
    }

    pub(crate) fn finalize_post_walk(&mut self) {
        // Each step is timed on its own (ScopedNs, per-file exclusive time):
        // finalize's cost doesn't track file size, and one aggregate tag
        // can't say which step it is.
        {
            let _g = crate::util::ghost_stats::ScopedNs::start("finalize::seal_unrowed");
            self.seal_unrowed_attachment_names();
            self.writes_unnamed_slots = self.witnesses.touches(&self.scopes, None).any(|t| t.by.is_none());
        }
        self.symbols.seal_baseline();
        self.refs.seal_baseline();
        self.seal_witness_baseline();
    }

    /// Adopt build-time witnesses minted after assembly (a pack's slot
    /// values, whose owner is a type only the assembled analysis answers),
    /// sealed into the enrichment baseline as `adopt_path_symbols` seals
    /// its symbols.
    pub fn adopt_witnesses(&mut self, witnesses: Vec<crate::model::witnesses::Witness>) {
        for w in witnesses {
            self.witnesses.push(w);
        }
        self.seal_witness_baseline();
    }

    /// Seal the bag as built: the enrichment baseline and the stamp its
    /// stored rows carry describe the same witnesses by construction.
    pub(super) fn seal_witness_baseline(&mut self) {
        self.base_witness_count = self.witnesses.len();
        self.equations_stamp = Some(self.answers_stamp());
        self.settle_bag(false);
    }

    /// A hash of everything an answer reads of this file: its witnesses, and
    /// what the query context hands out beside them (a question can turn on
    /// whether a class is declared here, which no witness says).
    fn answers_stamp(&self) -> u64 {
        use crate::model::witnesses::{wire_hash, BagContext};
        // A new field of the context is hashed here or does not compile.
        let BagContext {
            file: _, // names a recursion's declarations: presentation
            scopes,
            symbols,
            pack, // only what a dispatch reads of it, below
            index: _,             // other files' answers, never the row's
            package_parents: _,   // `packages`, below
            imports,
            rails,
            containers: _, // the plugins', the same for each file
            plugin_code,
            asked_in: _,          // whose question it is, which the caller says
            stands_in: _,         // only code has one, and this is a file
            row_of: _,            // nor is a file a row of one
            equations: _, // this hash
            // The language's own, the same for each of its files.
            lattice: _,
            member_spaces: _,
            iteration: _,
            variable_holds: _,
        } = self.bag_context(None);
        // Order-free: each table is a map.
        let packages = self.packages.every().fold(0u64, |acc, p| acc.wrapping_add(wire_hash(&p)));
        let specializes = pack.specializes.every().fold(0u64, |acc, s| acc.wrapping_add(wire_hash(&s)));
        let templates = pack.template_params.iter().fold(specializes, |acc, t| acc.wrapping_add(wire_hash(&t)));
        wire_hash(&(self.witnesses.sealed_fingerprint(), scopes, symbols, packages, templates, imports, rails, plugin_code.equations_stamp(), &self.language))
    }

    /// Name the bag this copy holds (`BagId`): run by whatever last wrote
    /// it, or put it here. A bag left unnamed is only shared less.
    /// `enriched` says enrichment ran even where it added nothing; one that
    /// added something shows in the length, whoever settles it.
    pub(super) fn settle_bag(&mut self, enriched: bool) {
        if let Some(sealed) = self.equations_stamp {
            let enriched = enriched || self.witnesses.len() != self.base_witness_count;
            self.witnesses.settle(self.origin.as_deref(), sealed, enriched.then_some(self.base_witness_count));
        }
    }

    /// Put back the bag this analysis was stored with.
    pub(crate) fn restore_bag(&mut self, bag: crate::model::witnesses::WitnessBag) {
        self.witnesses = bag;
        self.bag_evicted = false;
        self.settle_bag(false);
    }

    /// The stamp of what this copy answers from: `None` once enrichment has
    /// added to it, since what an enriched bag solves to depends on other
    /// files too (an evicted bag rehydrates sealed).
    pub fn equations_stamp(&self) -> Option<u64> {
        self.equations().filter(|e| !e.added_to).map(|e| e.stamp)
    }

    /// The equations this copy was sealed with, and whether enrichment has
    /// added to them.
    pub(super) fn equations(&self) -> Option<crate::model::witnesses::Equations> {
        let added_to = !self.bag_evicted && self.witnesses.len() != self.base_witness_count;
        self.equations_stamp.map(|stamp| crate::model::witnesses::Equations { stamp, added_to })
    }

    /// Derive `unrowed_attachment_names` from the FINAL bag: every
    /// class-keyed attachment name the relational rows would deny.
    ///
    /// The mirror must be at least as generous as the row probes it
    /// licenses skipping against — `sym_member_row_exists` matches a
    /// symbol's raw name OR its match key under the attachment's package,
    /// and the mention probe matches any ref's match key — so a name is
    /// KEPT (fail-open at probe time) unless one of those forms provably
    /// backs it. Runs before the seals, on the builder path only;
    /// hand-crafted test FAs carry an empty vec, which the pre-filter
    /// cannot mis-trust because their rows are never shredded.
    fn seal_unrowed_attachment_names(&mut self) {
        use crate::model::witnesses::WitnessAttachment;
        let mut ref_keys: HashSet<String> = HashSet::new();
        for r in self.refs().every() {
            ref_keys.insert(r.match_key(self.names()));
        }
        // One pass over the symbols, THEN one over the attachments. The
        // per-attachment symbols scan this replaces was attachments x
        // symbols — quadratic exactly where the residue matters (a Mojo
        // file's bridge writeback mints an attachment per entity per
        // bridged class, against the same file's full symbol table).
        let mut sym_names: HashMap<&str, HashSet<String>> = HashMap::new();
        for s in self.symbols().every() {
            if let Some(p) = s.package.as_deref() {
                let names = sym_names.entry(p).or_default();
                let key = super::name_match_key(&s.name, self.names());
                if key != s.name {
                    names.insert(key);
                }
                names.insert(s.name.clone());
            }
        }
        let mut out: Vec<String> = Vec::new();
        for att in self.witnesses.attachments() {
            match att {
                WitnessAttachment::Member { owner: package, name, aspect: crate::model::witnesses::MemberAspect::Returns, .. } => {
                    // A class with LOCAL parent edges (declared or dynamic)
                    // fails the pre-filter open at the gate battery for
                    // EVERY name, so its entries here would be dead weight —
                    // and the local-inheritance writeback attaches every
                    // parent method under the child, so a single-file
                    // Base/Derived pair would otherwise list the whole
                    // parent surface. Skipping them keeps the residue
                    // plugin-sized: bridges, parametric declarations,
                    // overrides.
                    if !self.declared_parents(package).is_empty()
                        || self.has_dynamic_parents(package)
                    {
                        continue;
                    }
                    let backed = sym_names
                        .get(package.as_str())
                        .is_some_and(|names| names.contains(name));
                    if !backed {
                        out.push(name.clone());
                    }
                }
                WitnessAttachment::Member { name: key, aspect: crate::model::witnesses::MemberAspect::Holds, .. } => {
                    if !ref_keys.contains(key)
                        && !ref_keys.contains(&super::name_match_key(key, self.names()))
                    {
                        out.push(key.clone());
                    }
                }
                _ => {}
            }
        }
        out.sort();
        out.dedup();
        self.unrowed_attachment_names = out;
    }

    /// Every member access's receiver, asked in source order inside one memo
    /// pass: what a reader sweeping the whole file (a diagnostics publish)
    /// pays, and what a sweep pays once per file it reads a receiver in
    /// (`SweepReceivers::file_pass`). The cost pins measure it.
    pub(crate) fn resolve_every_receiver(&self, module_index: Option<&dyn CrossFileLookup>) {
        let _answers = self.query_pass(module_index);
        let mut order: Vec<&Ref> = self.refs.every().filter(|r| r.member_site().is_some()).collect();
        order.sort_by_key(|r| (r.span.start, r.span.end));
        for r in order {
            self.resolve_receiver_shared(r, module_index);
        }
    }

    /// A member access's receiver, every arm resolved to its dispatch
    /// target. Goes through the session's receiver memo.
    pub(crate) fn receiver_of(&self, r: &Ref, module_index: Option<&dyn CrossFileLookup>) -> FrozenReceiver {
        let (classes, source) = self.resolve_receiver_shared(r, module_index);
        let open = classes.is_open();
        let arms = classes
            .anywhere()
            .map(|cn| {
                let want = MemberKind::of_ref(&r.kind).unwrap_or(MemberKind::CALLABLE);
                let resolved =
                    self.resolve_member_key_in_ancestors(cn, r.member_key(self.names()), module_index, want);
                match resolved {
                    Some(MethodResolution::Local { sym_id, .. }) => MethodTarget::Local {
                        sym_id,
                        invocant_class: cn.to_string(),
                    },
                    // Method found cross-file, OR the invocant class is
                    // known but the method isn't found on it locally and
                    // the class has cross-file parents / a cross-file
                    // body the index may carry. Either way the invocant
                    // froze, so keep the edge (CrossFile); the rename
                    // chain still gates which targets it matches. A class
                    // with no method and no parents still resolved its
                    // invocant — the edge records that fact; find_def's
                    // method-not-found arm returns None honestly.
                    _ => MethodTarget::CrossFile { invocant_class: cn.to_string() },
                }
            })
            .collect();
        FrozenReceiver::from_receiver_arms(arms, open, source, ReceiverView::of(module_index))
    }

    /// The dispatch target of a member access whose receiver is one class:
    /// the one the extractor froze on a synthesized member ref, else
    /// resolved here.
    pub(crate) fn member_target(&self, r: &Ref, module_index: Option<&dyn CrossFileLookup>) -> Option<MethodTarget> {
        match r.frozen_receiver() {
            Some(f) => f.single().cloned(),
            None if r.member_site().is_some_and(|site| !site.invocant.is_bridged()) => {
                self.receiver_of(r, module_index).single().cloned()
            }
            None => None,
        }
    }

    /// Link each owner-resolved key ref not yet linked to the `HashKeyDef`
    /// its owner declares under its name.
    pub(super) fn link_hash_key_defs(&mut self) {
        let hashkey_defs: HashMap<(&str, &HashKeyOwner), SymbolId> = self.symbols.every()
            .filter_map(|sym| match &sym.detail {
                SymbolDetail::HashKeyDef { owner, .. } => Some(((sym.name.as_str(), owner), sym.id)),
                _ => None,
            })
            .collect();
        let links: Vec<(usize, SymbolId)> = self.refs.every().enumerate()
            .filter(|(_, r)| r.resolved_symbol().is_none())
            .filter_map(|(i, r)| Some((i, *hashkey_defs.get(&(r.target_name.as_str(), r.hash_key_owner()?))?)))
            .collect();
        for (i, sid) in links {
            self.refs.link_owned_symbol(i, sid);
        }
    }

    /// Rebuild all derived indices after deserialization.
    /// Idempotent: safe to call on a freshly deserialized `FileAnalysis` whose
    /// index fields were zeroed by `#[serde(skip, default)]`.
    pub fn after_deserialize(&mut self) {
        self.symbols.rebuild_indices();
        // Clear first in case this is called on a populated FileAnalysis.
        self.export_lookup.clear();
        self.build_indices();
        self.settle_bag(false);
    }

    fn build_indices(&mut self) {
        // Link HashKeyAccess refs to their HashKeyDef symbols whenever the
        // owner is already resolved, so `refs_to_symbol(def_id)` returns all
        // accesses in O(1) — what references, rename, and highlights consume.
        self.link_hash_key_defs();

        // Link DispatchCall refs → Handler symbols by (owner, name). A
        // DispatchCall whose owner couldn't be resolved at build time (e.g.
        // `$obj->emit('x')` where `$obj` type isn't known yet) stays
        // unlinked here and may be re-resolved by enrichment when the
        // cross-file receiver type becomes known.
        //
        // Unlike hash keys, multiple Handlers with the same (owner, name)
        // legitimately coexist (stacked registrations) — we link the ref
        // to the *first* def found so the linked symbol is a single target,
        // and rely on `refs_to_symbol` walking all stacked defs separately
        // for features like references/rename. A qualified pair reads its
        // qualifier at query time, so only unqualified ones link here.
        let handler_defs: HashMap<(&str, &HandlerOwner), SymbolId> = self.symbols.every()
            .filter_map(|sym| match &sym.detail {
                SymbolDetail::Handler { owner, qualifier: None, .. } => Some(((sym.name.as_str(), owner), sym.id)),
                _ => None,
            })
            .collect();
        let mut handler_resolutions: Vec<(usize, SymbolId)> = Vec::new();
        for (i, r) in self.refs.every().enumerate() {
            if r.resolved_symbol().is_some() { continue; }
            if let Some(key) = r.handler_key().filter(|k| k.qualifier.is_none()) {
                if let Some(&sid) = handler_defs.get(&(key.name, key.owner)) {
                    handler_resolutions.push((i, sid));
                }
            }
        }
        for (idx, sid) in handler_resolutions {
            self.refs.link_owned_symbol(idx, sid);
        }

        self.refs.rebuild_indices(&self.pack.names);

        // Export membership set — union of export + export_ok for O(1) lookup.
        self.export_lookup = self.export.iter()
            .chain(self.export_ok.iter())
            .cloned()
            .collect();
    }

    /// True if `name` appears in `@EXPORT` or `@EXPORT_OK` for this module.
    /// O(1) via `export_lookup` (built by `build_indices`).
    pub fn exports_name(&self, name: &str) -> bool {
        self.export_lookup.contains(name)
    }

    /// A producer module's export surface — the names a consumer's `use` can
    /// bring into scope, split into the default set (`@EXPORT`, auto-imported by
    /// a bare `use M;`), the optional set (`@EXPORT_OK`, opt-in only), and tags
    /// (`%EXPORT_TAGS`, with `:DEFAULT` synthesized as `@EXPORT`). This is the
    /// single structure `imported_names` evaluates a consumer's import spec
    /// against, so diagnostics and nav share one notion of "what does this
    /// module export, and what does this `use` bind."
    pub fn export_surface(&self) -> ExportSurface<'_> {
        ExportSurface {
            analysis: self,
            default_set: None,
            optional_set: None,
            tags: None,
            all_names: None,
            unread: self.unread_exports,
        }
    }

    /// What `use module` binds through an `import` it does not declare:
    /// `use` calls the first `import` up `module`'s MRO, and an `import`
    /// declared by another class exports what that class lists — Data::
    /// Printer's for `use DDP`. Exporter's own `import` reads the lists of
    /// the class it was called on, so a class inheriting it exports only
    /// what it lists itself: Exporter lists nothing, and nothing is lent.
    fn inherited_import_lists(
        &self,
        module: &str,
        module_index: &dyn CrossFileLookup,
    ) -> Option<(Vec<String>, Vec<String>, UnreadExports)> {
        use crate::model::conventions::IMPORT_SUB;
        // Only a parent edge lends an `import`; most packages (`main`
        // above all) declare none.
        if self.declared_parents(module).is_empty() {
            return None;
        }
        // Asked once per export query, so every step is a lookup until one
        // could matter: the symbol index says which classes may declare an
        // `import` (it files a file's names under each package the file
        // registers, so it over-approximates), a class's lists are its
        // file's, and only lists worth lending pay for reading the class's
        // symbols to confirm the `import` is its own. The MRO past `module`
        // starts at the parents this file gives it: each candidate file
        // answers for its own `@ISA` and its own `import`, and FHEM's
        // `main` has hundreds of them.
        let declares_here = |cls: &str| {
            !self.callables_in_class(IMPORT_SUB, cls).is_empty()
        };
        let may_declare = |cls: &str| declares_here(cls) || module_index.module_has_symbol(IMPORT_SUB, cls);
        let declares = |cls: &str| {
            declares_here(cls)
                || module_index
                    .visible_def_candidates(cls, Acquire::Land)
                    .iter()
                    .any(|c| module_index.symbols_present(c).has_sub_in_package(IMPORT_SUB, cls))
        };
        let lists_of = |cls: &str| -> Option<(Vec<String>, Vec<String>, UnreadExports)> {
            let listing = |fa: &FileAnalysis| {
                (!fa.export.is_empty() || !fa.export_ok.is_empty()).then(|| (fa.export.clone(), fa.export_ok.clone(), fa.unread_exports))
            };
            if declares_here(cls) || self.find_type_decl(cls).is_some() {
                return listing(self);
            }
            module_index.visible_def_candidates(cls, Acquire::Land).iter().find_map(|c| listing(&c.analysis))
        };
        use crate::model::graph::{EdgeKindMask, GraphView, Node, WalkControl};
        let graph = GraphView::new(self, Some(module_index));
        // `Some(answer)` once a class whose `import` runs is reached.
        let mut answer: Option<Option<(Vec<String>, Vec<String>, UnreadExports)>> = None;
        {
            let mut visit = |cls: &str| {
                if cls == module || !may_declare(cls) {
                    return false;
                }
                match lists_of(cls) {
                    // Lending nothing whether or not the `import` is its own.
                    None => answer = Some(None),
                    Some(lists) if declares(cls) => answer = Some(Some(lists)),
                    Some(_) => return false,
                }
                true
            };
            for parent in self.declared_parents(module) {
                let mut found = visit(parent);
                if !found {
                    graph.walk(Node::Class(parent.clone()), EdgeKindMask::INHERITS, &mut |n| match n {
                        Node::Class(c) if visit(c) => {
                            found = true;
                            WalkControl::Stop
                        }
                        _ => WalkControl::Continue,
                    });
                }
                if found {
                    break;
                }
            }
        }
        let lists = answer??;
        // An `import` this file gives the module shadows the inherited one
        // (in this file's view, as its `@ISA` is).
        if declares_here(module) {
            return None;
        }
        Some(lists)
    }

    /// Like `export_surface`, but resolved through `module_index`: a module
    /// exporting nothing answers with what the `import` it inherits exports
    /// (`inherited_import_lists`), and every re-exported module's surface
    /// (default ∪ optional ∪ tags) is merged in, walked cross-file via
    /// `walk_reexports` (seen-set for cycles, fan-out
    /// cap). With neither, the result is `export_surface` (own-only, zero
    /// extra storage). `module` is the name the consumer `use`d — the
    /// package whose MRO `use` finds `import` on. The stored analysis is
    /// never patched: what an inherited `import` lends depends on which
    /// files the map places, so it is a query. This is the one closure
    /// site — the consumer evaluator (`imported_names`) is untouched; it
    /// binds whatever the surface reports.
    pub fn export_surface_with_index(
        &self,
        module: &str,
        module_index: &dyn CrossFileLookup,
    ) -> ExportSurface<'_> {
        let inherited = if self.export.is_empty() && self.export_ok.is_empty() {
            self.inherited_import_lists(module, module_index)
        } else {
            None
        };
        self.surface_with_reexports(inherited, module_index)
    }

    /// `export_surface_with_index` without the inherited `import`: the lists
    /// this file states and the surfaces it re-exports. For a sweep that
    /// reaches every lender on its own — `ModuleIndex::find_exporters` walks
    /// down from each class whose `import` lends — and so need not ask every
    /// file of a name (FHEM's hundreds of `main` files) up its MRO.
    pub fn listed_export_surface_with_index(&self, module_index: &dyn CrossFileLookup) -> ExportSurface<'_> {
        self.surface_with_reexports(None, module_index)
    }

    fn surface_with_reexports(
        &self,
        inherited: Option<(Vec<String>, Vec<String>, UnreadExports)>,
        module_index: &dyn CrossFileLookup,
    ) -> ExportSurface<'_> {
        if self.reexport_modules.is_empty() && inherited.is_none() {
            return self.export_surface();
        }

        let (mut default_set, mut optional_set, mut unread) =
            inherited.unwrap_or_else(|| (self.export.clone(), self.export_ok.clone(), self.unread_exports));
        let mut tags: HashMap<String, Vec<String>> = self.export_tags.clone();
        unread.add(self.unread_exports);

        // Merge every re-exported module's surface, walking the edges through the
        // one shared traversal (cycle-bounded + fan-out-capped). Own surface is
        // already seeded above, so we seed the queue with `reexport_modules`.
        walk_reexports(module_index, self.reexport_modules.iter().cloned(), &mut |_, files| {
            for a in files.iter().map(|f| &f.analysis) {
                unread.add(a.unread_exports);
                for n in &a.export {
                    if !default_set.contains(n) {
                        default_set.push(n.clone());
                    }
                }
                for n in &a.export_ok {
                    if !optional_set.contains(n) {
                        optional_set.push(n.clone());
                    }
                }
                for (tag, members) in &a.export_tags {
                    let bucket = tags.entry(tag.clone()).or_default();
                    for m in members {
                        if !bucket.contains(m) {
                            bucket.push(m.clone());
                        }
                    }
                }
            }
            std::ops::ControlFlow::Continue(())
        });

        // What it takes from a module nobody has can't be told.
        unread.default |= self.reexport_modules.iter().any(|m| !module_index.holds_class(m, Acquire::Held));

        let mut all_names: HashSet<String> = HashSet::new();
        all_names.extend(default_set.iter().cloned());
        all_names.extend(optional_set.iter().cloned());
        for members in tags.values() {
            all_names.extend(members.iter().cloned());
        }

        ExportSurface {
            analysis: self,
            default_set: Some(default_set),
            optional_set: Some(optional_set),
            tags: Some(tags),
            unread,
            all_names: Some(all_names),
        }
    }

}

/// Per-bucket resident-heap estimate for one or many `FileAnalysis`es, summed
/// by `add`. Measurement support for the bounded-memory work
/// (`docs/adr/memory-slice-2-lru.md`); NOT on any query path, wired only behind
/// the `PERL_LSP_HEAP_DUMP` env gate at the end of pack indexing.
///
/// Methodology: flat `size_of` of each collection's element footprint times its
/// `capacity` (so `Vec`/`HashMap` backing slack is counted), plus the deep
/// `String` capacities of the dominant string-bearing buckets (ref target
/// names, symbol names, the include closure, the reverse-index keys). Deep
/// strings inside the long-tail structs are NOT drilled — a deliberate,
/// documented undercount that keeps the probe cheap; the dominant buckets it
/// drills are what the eviction design turns on.
#[derive(Default, Clone, Debug)]
pub struct HeapBreakdown {
    pub files: usize,
    /// `refs` vec + every ref's `target_name`.
    pub refs: usize,
    /// `symbols` vec + names/packages/attributes.
    pub symbols: usize,
    /// Witness-bag `witnesses` vec.
    pub witness_vec: usize,
    /// Witness-bag rebuilt attachment index (serde-skip, rebuilt on load).
    pub witness_index: usize,
    /// `include_closure` + `include_directives` strings — the abseil
    /// header-path duplication.
    pub include: usize,
    /// `scopes` vec + package names.
    pub scopes: usize,
    /// The serde-skip reverse indices rebuilt on load (the ref table's
    /// name/target/call lookups, the symbol table's name/scope lookups, … ).
    pub rebuilt_indices: usize,
    /// `imports` + `fold_ranges`.
    pub bindings: usize,
    /// The pack/cpp flat fact vectors (domain sites, flow edges, macro defs,
    /// guard/deref sites, projections, moved-from, regions, …).
    pub cpp_extras: usize,
    /// The per-package small maps/sets (parents, uses, frameworks, exports,
    /// role/dynamic sets, provenance, template params, …).
    pub misc: usize,
    /// `size_of::<FileAnalysis>()` — the inline struct shell, once per file.
    pub shell: usize,
}

impl HeapBreakdown {
    pub fn add(&mut self, o: &HeapBreakdown) {
        self.files += o.files;
        self.refs += o.refs;
        self.symbols += o.symbols;
        self.witness_vec += o.witness_vec;
        self.witness_index += o.witness_index;
        self.include += o.include;
        self.scopes += o.scopes;
        self.rebuilt_indices += o.rebuilt_indices;
        self.bindings += o.bindings;
        self.cpp_extras += o.cpp_extras;
        self.misc += o.misc;
        self.shell += o.shell;
    }

    pub fn total(&self) -> usize {
        self.refs
            + self.symbols
            + self.witness_vec
            + self.witness_index
            + self.include
            + self.scopes
            + self.rebuilt_indices
            + self.bindings
            + self.cpp_extras
            + self.misc
            + self.shell
    }
}

impl HeapBreakdown {
    /// The buckets as (name, bytes) pairs — ONE spelling of the bucket list,
    /// shared by the Display report and the JSON sink, so a new bucket can't
    /// appear in one and silently not the other.
    pub fn buckets(&self) -> [(&'static str, usize); 11] {
        [
            ("refs", self.refs),
            ("symbols", self.symbols),
            ("witness_vec", self.witness_vec),
            ("witness_index", self.witness_index),
            ("include", self.include),
            ("scopes", self.scopes),
            ("rebuilt_indices", self.rebuilt_indices),
            ("bindings", self.bindings),
            ("cpp_extras", self.cpp_extras),
            ("misc", self.misc),
            ("shell", self.shell),
        ]
    }
}

/// Streaming writer for `$PERL_LSP_HEAP_JSON[_DIR]`: per-file heap-bucket
/// rows plus the aggregate and the path-intern table. Push-style because
/// both producers iterate under locks that forbid keeping the borrows —
/// the pack registry walk and the sweep's entry list.
///
/// WHAT THE NUMBERS MEAN: the composition of the analyses AS HELD at the
/// call site. Resident index copies are stripped after persist, so on a
/// default run this reports the stripped residents (small refs/symbols
/// buckets ARE the finding — eviction working). It is NOT a peak-RSS
/// attribution — pair it with /usr/bin/time for totals.
pub struct HeapJson {
    out: Option<String>,
    agg: HeapBreakdown,
    first: bool,
}

impl HeapJson {
    pub fn new() -> Self {
        let requested = crate::util::json_sink::Sink::Heap.requested();
        HeapJson {
            out: requested.then(|| String::from("{\n  \"files\": [")),
            agg: HeapBreakdown::default(),
            first: true,
        }
    }

    pub fn push(&mut self, path: &std::path::Path, fa: &FileAnalysis) {
        use std::fmt::Write as _;
        let Some(out) = self.out.as_mut() else { return };
        let h = fa.heap_estimate();
        let _ = write!(
            out,
            "{}\n    {{\"path\": \"{}\"",
            if self.first { "" } else { "," },
            crate::util::json_sink::esc(&path.display().to_string())
        );
        for (name, bytes) in h.buckets() {
            let _ = write!(out, ", \"{name}\": {bytes}");
        }
        let _ = write!(out, "}}");
        self.agg.add(&h);
        self.first = false;
    }

    /// Write the sink. No-op when the env never asked.
    pub fn finish(self) {
        use std::fmt::Write as _;
        let Some(mut out) = self.out else { return };
        let _ = write!(out, "\n  ],\n  \"total\": {{\"files\": {}", self.agg.files);
        for (name, bytes) in self.agg.buckets() {
            let _ = write!(out, ", \"{name}\": {bytes}");
        }
        let (paths, bytes) = super::path_intern::table_stats();
        let _ = write!(
            out,
            "}},\n  \"path_intern\": {{\"paths\": {paths}, \"bytes\": {bytes}}}\n}}\n"
        );
        crate::util::json_sink::write_if_requested(crate::util::json_sink::Sink::Heap, &out);
    }
}

impl std::fmt::Display for HeapBreakdown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mb = |b: usize| b as f64 / 1_048_576.0;
        let t = self.total().max(1);
        let row = |f: &mut std::fmt::Formatter<'_>, name: &str, b: usize| {
            writeln!(
                f,
                "  {name:<20} {:>9.1} MB  ({:>4.1}%)",
                mb(b),
                b as f64 / t as f64 * 100.0
            )
        };
        writeln!(
            f,
            "FileAnalysis heap composition ({} files, ~{:.1} MB estimated payload):",
            self.files,
            mb(self.total())
        )?;
        row(f, "refs", self.refs)?;
        row(f, "rebuilt_indices", self.rebuilt_indices)?;
        row(f, "witness_vec", self.witness_vec)?;
        row(f, "witness_index", self.witness_index)?;
        row(f, "symbols", self.symbols)?;
        row(f, "include_closure", self.include)?;
        row(f, "scopes", self.scopes)?;
        row(f, "bindings", self.bindings)?;
        row(f, "cpp_extras", self.cpp_extras)?;
        row(f, "misc_maps", self.misc)?;
        row(f, "struct_shell", self.shell)?;
        write!(f, "  {:-<20} {:>9.1} MB", "TOTAL ", mb(self.total()))
    }
}

/// Flat vec footprint: element size times capacity (backing slack counted).
#[allow(clippy::ptr_arg)]
pub(super) fn vcap<T>(v: &Vec<T>) -> usize {
    v.capacity() * std::mem::size_of::<T>()
}

/// Flat map footprint — hashbrown: ~1 control byte per slot on top of the
/// (K,V) pair.
pub(super) fn mcap<K, V>(m: &HashMap<K, V>) -> usize {
    m.capacity() * (std::mem::size_of::<(K, V)>() + 1)
}

pub(super) fn scap<T>(s: &HashSet<T>) -> usize {
    s.capacity() * (std::mem::size_of::<T>() + 1)
}

/// `HashMap<String, Vec<V>>`: flat table + deep key strings + value vecs.
pub(super) fn map_str_vec<V>(m: &HashMap<String, Vec<V>>) -> usize {
    let mut b = mcap(m);
    for (k, v) in m {
        b += k.capacity() + v.capacity() * std::mem::size_of::<V>();
    }
    b
}

impl FileAnalysis {
    /// Estimate this analysis's resident heap by bucket. See `HeapBreakdown`.
    pub fn heap_estimate(&self) -> HeapBreakdown {
        // The per-package table: flat entries + key strings + the name
        // vecs each entry owns. The `bool`/`Option` lanes ride the entry
        // struct, already counted by `mcap`.

        let mut h = HeapBreakdown {
            files: 1,
            shell: std::mem::size_of::<FileAnalysis>(),
            ..Default::default()
        };

        // refs + their indices — the dominant bucket for a big-fan-in TU.
        self.refs.heap_add(&mut h);

        // symbols + their deep strings + their name/scope indices.
        self.symbols.heap_add(&mut h);

        // witness bag.
        let (wv, wi) = self.witnesses.heap_bytes_estimate();
        h.witness_vec = wv;
        h.witness_index = wi;

        // the pack lane (include graph, macros, template params, regions)
        // and the plugin lane (namespaces, loads, emissions).
        self.pack.heap_add(&mut h);
        self.plugin.heap_add(&mut h);

        // scopes.
        h.scopes = self.scopes.heap_bytes()
            + self
                .scopes
                .iter()
                .map(|s| s.package.as_ref().map_or(0, |p| p.capacity()))
                .sum::<usize>();

        // The serde-skip reverse indices (rebuilt on load, resident-only).
        // The ref- and symbol-keyed shares of this bucket are added by the
        // tables' own `heap_add`.
        h.rebuilt_indices += self.export_lookup.capacity() * (std::mem::size_of::<String>() + 1)
            + self.export_lookup.iter().map(|s| s.capacity()).sum::<usize>();

        // bindings / imports.
        h.bindings = self.imports.heap_bytes()
            + vcap(&self.fold_ranges)
            + vcap(&self.file_loads)
            + vcap(&self.computed_subs)
            + vcap(&self.name_guards)
            + vcap(&self.unreadable)
            + vcap(&self.ignores)
            + self.ignores.iter().map(IgnoreComment::heap_bytes).sum::<usize>();

        // flat fact vectors. The pack and plugin lanes add their own.
        h.cpp_extras += vcap(&self.provisional_dispatches)
            + vcap(&self.guard_sites)
            + vcap(&self.sub_needs)
            + self.sub_needs.iter().map(|s| std::mem::size_of_val(&*s.uses) + s.uses.iter().filter(|(_, by)| matches!(by, ArgumentUse::Declared(_))).count() * std::mem::size_of::<crate::model::witnesses::BagType>() + std::mem::size_of_val(&*s.hands) + s.hands.iter().map(|h| std::mem::size_of_val(&*h.args)).sum::<usize>() + std::mem::size_of_val(&*s.names)).sum::<usize>()
            + vcap(&self.arrow_deref_sites)
            + self.attr_projections.heap_bytes()
            + vcap(&self.flow_edges)
            + vcap(&self.loader_config_params)
            + self.namespace_ranges.heap_bytes();

        // per-package small maps/sets + export lists.
        h.misc += self.packages.heap_bytes()
            + self.prototypes.heap_bytes()
            + map_str_vec(&self.export_tags)
            + mcap(&self.type_provenance)
            + scap(&self.reassigned_vars)
            + vcap(&self.column_keyed_verbs)
            + vcap(&self.containers)
            + vcap(&self.export)
            + vcap(&self.export_ok)
            + vcap(&self.reexport_modules)
            + vcap(&self.referenced_identities)
            + vcap(&self.referenced_free_names)
            + vcap(&self.unrowed_attachment_names);

        h
    }
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod lifecycle_tests;
