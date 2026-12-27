//! The plugin lane: what plugins declared, emitted, and deferred for this
//! file.
//!
//! Native Perl resolution never mints any of it — every field is fed by
//! the plugin registry (`docs/adr/plugin-system.md`), so the lane has one
//! owner for its assembly, its Surface bindings and its heap arm.

use super::*;

/// Everything plugin machinery contributed to one file's analysis.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PluginFacts {
    /// Plugin-declared namespaces. Each is a scope managed by a plugin
    /// (a Mojolicious app, a Minion instance, an event-emitter subclass,
    /// …). Declares bridges into Perl-space and owns a set of entities.
    /// Lookups union these with native Perl resolution — see
    /// `ModuleIndex::for_each_entity_bridged_to` for the cross-file primitive.
    #[serde(default)]
    pub namespaces: Vec<PluginNamespace>,

    /// Caller-side loader facts: this file loads plugin `name` and
    /// passes the value at `config_span`. Joined at enrichment with
    /// the loaded module's `loader_config_params` markers.
    #[serde(default)]
    pub loads: Vec<PluginLoadFact>,

    /// Plugin-emitted diagnostics (`EmitAction::Diagnostic` from a
    /// pattern's `on_match`). `collect_diagnostics` converts them to
    /// LSP diagnostics alongside the native channels; provenance rides
    /// on `plugin_id` (surfaced as the diagnostic source).
    #[serde(default)]
    pub diagnostics: Vec<PluginDiagnostic>,

    /// Plugin pattern emissions deferred because a class trigger
    /// couldn't be confirmed against LOCAL-only ancestry at build (rule #1).
    /// Re-fired by `enrich_imported_types_with_keys` when the package's
    /// cross-file ancestry resolves a gate prefix — the emission analog of
    /// `provisional_dispatches`. See `GatedEmission`.
    #[serde(default)]
    pub gated_emissions: Vec<GatedEmission>,

    /// Manifest-declared app-surface consumer classes
    /// (`FrameworkPlugin::app_surface_consumers`), baked from the plugin
    /// registry at build so the query-time ancestor walk can inject the
    /// synthetic `APP_SURFACE_CLASS` parent (`parents_of`) without
    /// re-reading the registry.
    #[serde(default)]
    pub app_surface_consumers: Vec<String>,

    /// Manifest-declared framework meta-methods
    /// (`FrameworkPlugin::meta_methods`), baked from the registry at build.
    /// The unresolved-method diagnostic consults this union so core keeps
    /// only the true `UNIVERSAL::` surface — a per-framework name list in a
    /// consumer is the rule-#10 shape this exists to prevent.
    #[serde(default)]
    pub meta_methods: Vec<String>,

    /// The receiver expressions this file's handler owners wait on
    /// (`HandlerOwner::Receiver`), sorted, once each — symbols, refs and
    /// gated emissions alike. Never evicted, so the index knows from a
    /// stripped copy that a reader's view settles them.
    #[serde(default)]
    pub receiver_owners: Vec<Span>,
}

/// What the plugins say of this file in its own language, analysed as the
/// language's own builder reads any file: one sub for each text, so a
/// plugin's answer to a call is that sub's answer to it
/// (`WitnessPayload::Code`), and nothing here is a second reading of a type.
/// It stands apart from the file, since none of its tokens are in it. Only a
/// witness names a text of it, so it is part of the bag: a copy that holds
/// the one holds the other.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PluginCode {
    #[serde(deserialize_with = "read_nested")]
    analysis: Option<Box<FileAnalysis>>,
    subs: Vec<SymbolId>,
}

/// A whole analysis read in the middle of another one: it goes on with a
/// file's worth of stack of its own.
fn read_nested<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Box<FileAnalysis>>, D::Error> {
    crate::util::stack::with_stack_headroom(|| Deserialize::deserialize(d))
}

impl PluginCode {
    /// `subs[n]` is the sub in `analysis` whose body is text `n`.
    pub fn new(analysis: FileAnalysis, subs: Vec<SymbolId>) -> Self {
        PluginCode { analysis: Some(Box::new(analysis)), subs }
    }

    /// The code text `n` is in, and its sub there.
    pub fn sub(&self, n: u32) -> Option<(&FileAnalysis, SymbolId)> {
        Some((self.analysis.as_deref()?, *self.subs.get(n as usize)?))
    }

    /// The classes the texts name: demand of the file, as its own are.
    pub fn used_identities(&self) -> Vec<String> {
        self.analysis.as_ref().map_or_else(Vec::new, |fa| fa.used_identities())
    }

    /// What its answers turn on (`FileAnalysis::equations_stamp`).
    pub fn equations_stamp(&self) -> Option<u64> {
        self.analysis.as_ref().and_then(|fa| fa.equations_stamp())
    }

    /// The analysis it holds is one like any other, read back with its file.
    pub(crate) fn after_deserialize(&mut self) {
        if let Some(fa) = &mut self.analysis {
            fa.after_deserialize();
        }
    }

    /// Name its bag by the bag of the file it stands in.
    pub(crate) fn settle_beside(&mut self, about: crate::model::witnesses::BagId) {
        if let Some(fa) = &mut self.analysis {
            fa.witnesses.settle_beside(about);
        }
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        self.analysis.as_ref().map_or(0, |fa| std::mem::size_of::<FileAnalysis>() + fa.heap_estimate().total())
    }

    pub const NONE: &'static PluginCode = &PluginCode { analysis: None, subs: Vec::new() };
}

impl PluginFacts {
    /// Add this lane's footprint to a heap probe: the emission vectors and
    /// the declared-name lists. See [`HeapBreakdown`].
    pub fn heap_add(&self, h: &mut HeapBreakdown) {
        h.cpp_extras += vcap(&self.loads) + vcap(&self.gated_emissions);
        h.misc += vcap(&self.namespaces)
            + vcap(&self.diagnostics)
            + vcap(&self.app_surface_consumers)
            + vcap(&self.meta_methods)
            + vcap(&self.receiver_owners);
    }
}
