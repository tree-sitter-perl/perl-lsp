//! Framework plugin system.
//!
//! Plugins are pure functions from a hook `Context` to a `Vec<EmitAction>`.
//! Each `EmitAction` is converted into normal builder emissions by
//! `apply_action`, so plugin-produced `Symbol`/`Ref`/`HashKeyDef` entries are
//! indistinguishable from native ones downstream — const folding, cross-file
//! refs, and enrichment all compose automatically.
//!
//! The trait is object-safe so we can hold a mix of native Rust plugins and
//! Rhai-script plugins behind one registry.

use serde::{Deserialize, Serialize};

use crate::model::conventions::PERL_LANGUAGE;
use crate::model::file_analysis::{
    AccessKind, Bridge, HandlerDisplay, HandlerOwner, HashKeyOwner, InferredType, LintSeverity, ParamInfo, ParamPass,
    SlotPlace, Span, SymKind, SymbolDetail,
};

pub mod rhai_host;
#[cfg(test)]
mod api_surface_tests;

/// The plugin API this host speaks. A plugin declares the version it was
/// written for with `fn api()`; a plugin declaring another version is
/// refused at load (`PluginRegistry::refused`), and one declaring none is
/// read as version 1. Bump it with any change to what a plugin sees or
/// returns that would make an old plugin quietly wrong;
/// `plugin_api_surface_tests` fails on every such change until the
/// snapshot is updated alongside the decision. See
/// `docs/PLUGIN_AUTHORING.md` § API versions.
pub const PLUGIN_API: i64 = 2;

/// Process-wide registry of the plugins written for `language`: the bundled
/// ones plus anything in `plugin_search_dirs()` (`$PERL_LSP_PLUGIN_DIR` and
/// the nearest repo-local `.perl-lsp/`). Every reader names the language it
/// reads for, so no plugin is ever asked about another language's code.
/// Tests that need isolation use `build_with_plugins()`.
///
/// Keyed by the language and `plugin_source_paths()` rather than built once: the ~600 ms
/// compile (rhai plugins + pattern/flow queries) can then start at PROCESS
/// start, before the workspace root is known. If `initialize`'s root leaves
/// the on-disk plugin set unchanged — every workspace without a repo-local
/// `.perl-lsp/`, i.e. almost all of them — the early warm IS the registry
/// and the first `didOpen` build pays nothing. A root that does change the
/// set rebuilds here, exactly as expensive as the old lazy path.
pub fn plugin_registry(language: &'static str) -> std::sync::Arc<PluginRegistry> {
    static REG: KeyedCell<(&'static str, Vec<std::path::PathBuf>), PluginRegistry> = KeyedCell::new();
    REG.get_or_build((language, rhai_host::plugin_source_paths()), || build_registry(language), |reg| {
        // The pattern, flow and control queries are all over the Perl grammar.
        if language == PERL_LANGUAGE {
            warm_registry_queries(reg)
        }
    })
}

fn build_registry(language: &str) -> PluginRegistry {
    let engine =
        crate::util::timings::phase("registry::engine", || std::sync::Arc::new(rhai_host::make_engine()));
    let mut reg = PluginRegistry::new();
    crate::util::timings::phase("registry::rhai_compile", || {
        for p in rhai_host::load_bundled(language, engine.clone()) {
            reg.register(p);
        }
        for dir in rhai_host::plugin_search_dirs() {
            let (loaded, refused) = rhai_host::load_plugin_dir(&dir, language, engine.clone());
            for p in loaded {
                reg.register(p);
            }
            for why in refused {
                reg.refuse(why);
            }
        }
    });
    reg
}

/// Compile every pattern query now, once — before the parallel workspace
/// index charges `Query::new` to per-file build. See
/// `pattern_dispatch::warm_pattern_queries`. The flow and control documents
/// are independent of the pattern set, so they compile alongside rather
/// than after.
fn warm_registry_queries(reg: &PluginRegistry) {
    crate::util::timings::phase("registry::queries", || {
        rayon::join(
            || {
                crate::build::builder::pattern_dispatch::warm_pattern_queries(
                    reg.plugins.iter().flat_map(|p| p.patterns().iter()),
                )
            },
            || rayon::join(crate::build::builder::warm_flow_query, crate::build::builder::control::warm_ctl_query),
        )
    });
}

/// A process-wide value keyed by what it was built from, rebuilt when the
/// key moves. Its lock covers only `build`, which must stay off the rayon
/// pool; `warm` runs on the pool AFTER the value is installed, with no lock
/// held. A worker waiting inside a pool join steals other jobs, and a stolen
/// job that asks this cell for its value would otherwise block on the lock
/// that same join holds, forever (a gold run hung 18 minutes on it).
/// Racing callers wait only for the pool-free build; one that arrives
/// before the warm finishes gets the installed value and compiles on demand.
struct KeyedCell<K, V> {
    slot: std::sync::Mutex<Option<(K, std::sync::Arc<V>)>>,
}

impl<K: PartialEq, V> KeyedCell<K, V> {
    const fn new() -> Self {
        Self { slot: std::sync::Mutex::new(None) }
    }

    fn get_or_build(&self, key: K, build: impl FnOnce() -> V, warm: impl FnOnce(&V)) -> std::sync::Arc<V> {
        let built = {
            let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((cached_key, value)) = slot.as_ref() {
                if *cached_key == key {
                    return value.clone();
                }
            }
            let value = std::sync::Arc::new(build());
            *slot = Some((key, value.clone()));
            value
        };
        warm(&built);
        built
    }
}

// ---- Context snapshots passed to plugins ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArgInfo {
    /// Raw source text of the argument node.
    pub text: String,
    /// Constant-folded string if the arg is a literal/bareword or resolves
    /// through the constant table. `None` means "runtime/unknown".
    /// Multi-valued folds (a loop variable over `qw(...)`, the postfix
    /// `for` topic) surface their FIRST value here for back-compat;
    /// `string_values` carries them all.
    pub string_value: Option<String>,
    /// Every constant-folded candidate for this arg. Single-valued for
    /// literals; the full list for loop-variable / `$_` folds — a
    /// registration loop (`$app->helper($_ => …) for qw(a b c)`) is N
    /// registrations, and plugins fan out over this.
    #[serde(default)]
    pub string_values: Vec<String>,
    pub span: Span,
    /// For string-literal args, the span of the INNER content only —
    /// excludes the quote delimiters, heredoc markers, or `q{}`/`qq!!`
    /// wrappers. Comes directly from the `string_content` tree node,
    /// so plugins never need to compute offsets into the raw text.
    ///
    /// `None` for non-string args or empty string literals (no
    /// `string_content` child to point at).
    #[serde(default)]
    pub content_span: Option<Span>,
    /// The arg's syntactic value shape, classified one level deep —
    /// `Str` / `Num` / `HashPairs` (`{ k => v }`) / `ArrayItems`
    /// (`[ a, b ]` / `[qw/…/]`) / `Other`. This is the generic primitive
    /// for argument-shape-polymorphic verbs: a plugin reads
    /// `args[i].value_shape` and branches on the shape its own vocabulary
    /// cares about (Mojo's `query`/`stash`/`to` each accept a hashref,
    /// arrayref, pair list, or string for the same slot). Core owns the
    /// tree walk (rule #1); the plugin owns "what this shape means here"
    /// (rule #8/#10). Populated for every arg.
    #[serde(default)]
    pub value_shape: ValueShape,
    /// If this arg passes an anonymous sub (`sub ($a, $b) { ... }` or a
    /// block that begins with `my ($a, $b) = @_`), written here or held by
    /// a constant-folded scalar, its extracted param list.
    /// Used by handler-registration plugins (Mojo events, Dancer routes,
    /// etc.) to capture the handler's signature and store it on the
    /// HashKeyDef so signature help can surface it at call sites.
    #[serde(default)]
    pub sub_params: Vec<EmittedParam>,
    /// Whether this argument is a callable as written: `sub {...}` or
    /// `\&name`, here or in the one write a scalar's constant fold reaches
    /// (`my $h = sub {...}; get '/x' => $h`). `false` for any other value (a
    /// call, a copy, a branch): what such a value holds is read at query
    /// time, when an emission names it as its `callable`. `sub_params` and
    /// `ref_sub_name` read the same callable.
    #[serde(default)]
    pub is_callable: bool,
    /// If this arg is a refgen of a named sub (`\&foo`, `\&Foo::bar`,
    /// `\&$const_folded`), the referenced sub name (qualified or bare,
    /// exactly as `extract_names_from_refgen` yields). Lets a
    /// registration plugin (`->helper(name => \&_greet)`) carry the
    /// callback's first-param typing to the *named* sub's body, the
    /// same as it does for an inline `sub { ... }` via `sub_params`.
    /// `None` for non-refgen args and unresolvable `\&$var` names.
    #[serde(default)]
    pub ref_sub_name: Option<String>,
}

/// The classified shape of a fat-comma pair's value — generic, no DSL
/// vocabulary; the plugin maps `(keyword, shape)` to behavior. Every
/// variant carries data so it serializes to a single-key map: Rhai reads
/// `value.Str` / `value.HashPairs` / … as `()` when absent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ValueShape {
    /// A string literal's content or a bareword's text.
    Str(String),
    /// A numeric literal's text (`1` is the Moo `=> 1` shorthand).
    Num(String),
    /// `{ k => v, ... }` flattened to `(key, value)` string pairs.
    HashPairs(Vec<(String, String)>),
    /// `[ a, b ]` / `[qw/a b/]` flattened to its string items.
    ArrayItems(Vec<String>),
    /// A value we don't classify (coderef, scalar var, nested expr);
    /// carries the node kind for debugging.
    Other(String),
}

impl Default for ValueShape {
    /// Unclassified — the back-compat default when a serialized
    /// `ArgInfo` omits `value_shape`.
    fn default() -> Self {
        ValueShape::Other(String::new())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UseContext {
    pub module_name: String,
    /// Imports parsed out of the use-list (strings, barewords, qw()).
    pub imports: Vec<String>,
    /// Raw text of each arg — lets plugins detect flags like `-strict`.
    pub raw_args: Vec<String>,
    /// The use-list's string words with their source spans, so an action
    /// can anchor on the word it is about. Empty for a synthetic `use`.
    #[serde(default)]
    pub import_words: Vec<ImportWord>,
    /// `no Module LIST` rather than `use Module LIST`.
    #[serde(default)]
    pub negated: bool,
    pub current_package: Option<String>,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportWord {
    pub text: String,
    pub span: Span,
}

// ---- Emit actions — what a plugin produces ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmittedParam {
    pub name: String,
    pub default: Option<String>,
    /// Shorthand for a rest parameter: the name's sigil says which rest
    /// (`@` the leftover places, `%` the leftover pairs). Wins over `pass`
    /// only when `pass` names no rest.
    #[serde(default)]
    pub is_slurpy: bool,
    /// How a call's arguments reach the parameter (`"Named"`, `"Either"`, …).
    #[serde(default)]
    pub pass: ParamPass,
    /// Set on params that the user never types at the call site
    /// (`$self` for Perl methods, `$c` for Mojolicious helpers, …).
    /// Whoever emits the params decides — the core never infers
    /// invocancy from a name.
    #[serde(default)]
    pub is_invocant: bool,
}

impl From<EmittedParam> for ParamInfo {
    fn from(p: EmittedParam) -> Self {
        let pass = match (p.is_slurpy, p.pass.is_rest()) {
            (true, false) => match crate::model::conventions::unpacked_param_pass(&p.name) {
                ParamPass::Positional => ParamPass::RestPositional,
                rest => rest,
            },
            _ => p.pass,
        };
        ParamInfo {
            name: p.name,
            default: p.default,
            pass,
            key: None, invocant: if p.is_invocant { crate::model::file_analysis::Invocant::Stated } else { crate::model::file_analysis::Invocant::No },
            // A plugin-declared signature: nothing in the source binds it.
            binding_site: None,
        }
    }
}

/// What a plugin's `on_use` / `on_match` hooks can contribute to the builder.
///
/// Two classes of action live in this enum; the distinction matters
/// when adding a new variant.
///
/// **Data emissions** (`Method`, `HashKeyDef`, `HashKeyAccess`,
/// `Handler`, `DispatchCall`, `MethodCallRef`, `Symbol`, `PackageParent`,
/// `PluginNamespace`) contribute to the serialized `FileAnalysis` graph.
/// They round-trip through bincode and survive the module boundary.
/// Adding one of these is purely additive — no builder coupling.
///
/// **Builder side-effects** (`VarHolds`) reach INTO the builder's
/// in-progress state (`deferred_var_holds`). They're pragmatic: the
/// Perl-semantic data they carry doesn't fit the plain Symbol/Ref
/// vocabulary (the callback body's scope doesn't exist yet when
/// `VarHolds` is emitted), but they ARE the exceptions — prefer a data
/// emission when you can express the same thing that way. New
/// side-effect variants need explicit sign-off.
/// See [`FrameworkPlugin::topic_route_dsl`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopicRouteDsl {
    /// The `use` that puts the DSL in scope (gates the stack).
    pub module: String,
    /// Route verbs whose CALL can stand as a `->to` receiver.
    pub verbs: Vec<String>,
    /// The block function that scopes the base (push on entry, pop on
    /// exit).
    pub group_fn: String,
}

/// Where a dispatch call holds the arguments its handler receives, named
/// by the span of one of the match's captures.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum HandlerArgs {
    /// The elements of the array literal at this span
    /// (`enqueue(mail => [to => 'x'])`).
    Elements(Span),
    /// The call's arguments after the one at this span
    /// (`emit(ready => to => 'x')`).
    After(Span),
}

impl HandlerArgs {
    /// The region as the model records it on the dispatch's ref.
    pub fn region(self) -> crate::model::file_analysis::HandlerRegion {
        match self {
            HandlerArgs::Elements(s) => crate::model::file_analysis::HandlerRegion::Elements(s),
            HandlerArgs::After(s) => crate::model::file_analysis::HandlerRegion::After(s),
        }
    }
}

/// What a `MethodCallRef` calls its method on. The plugin says which kind of
/// receiver it has, so core never reads one back out of a string's shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallReceiver {
    /// The class named.
    Class(String),
    /// The value of the expression at the span, typed where the call is read.
    At(Span),
    /// A class key the plugin made from its framework's own spelling (a
    /// camelized Mojo controller name), matched to a class by `match_mode`.
    Bridged {
        token: String,
        #[serde(default)]
        match_mode: crate::model::conventions::BridgedMatch,
    },
    /// Such a key, read at query time as this plugin's `key` mark on the
    /// value at `at`.
    Mark {
        at: Span,
        key: String,
        #[serde(default)]
        match_mode: crate::model::conventions::BridgedMatch,
    },
}

/// A handler qualifier as a plugin declares it: its `key` mark on the value
/// at `at`, joined to the name by `sep` for display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualifierRead {
    pub at: Span,
    pub key: String,
    pub sep: String,
}

impl QualifierRead {
    /// The qualifier as the model stores it: the read names its plugin.
    pub fn of(self, plugin: &str) -> crate::model::file_analysis::HandlerQualifier {
        crate::model::file_analysis::HandlerQualifier { plugin: plugin.to_string(), at: self.at, key: self.key, sep: self.sep }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EmitAction {
    // ==== Data emissions ====

    /// Set the current topic-route base (the controller following
    /// sibling routes inherit). Applied to the innermost open scope
    /// frame of the walk's topic-route stack; the plugin that parses
    /// `->to('ctrl#…')` emits it when the receiver is its declared
    /// base-setter verb. Core never parses route specs.
    SetRouteBase {
        at: Span,
        on_class: String,
    },

    /// Mark the value of the method call spanning `at` (`InferredType::
    /// overlay`): `set` lands in the emitting plugin's namespace and `drop`
    /// keys leave it, applied only when the call's value is an `on_class`
    /// instance. The marks then ride the value through assignment and
    /// receiver-returning calls, and a query reads them back off the value
    /// (`docs/adr/brands.md`).
    Brand {
        at: Span,
        on_class: String,
        #[serde(default)]
        set: Vec<(String, String)>,
        #[serde(default)]
        drop: Vec<String>,
    },

    /// Emit an accessor-style method. Shorthand for Symbol + SymKind::Method +
    /// SymbolDetail::Sub. The plugin's id becomes the symbol's Namespace tag.
    ///
    /// `on_class` lets a plugin attach the method to a class other than the
    /// current one — used by Mojo helpers where `$app->helper(name => sub)`
    /// in a Lite script actually registers `name` as a method on
    /// `Mojolicious::Controller`. Default `None` means "use current
    /// package", matching the normal behavior for everything else.
    Method {
        name: String,
        span: Span,
        selection_span: Span,
        params: Vec<EmittedParam>,
        is_method: bool,
        return_type: Option<InferredType>,
        doc: Option<String>,
        #[serde(default)]
        on_class: Option<String>,
        /// Plugin's choice of LSP display kind (shown in outline + completion).
        /// `None` = use the default (Method → METHOD, Sub → FUNCTION) — the
        /// common case for plugins that just need "a method lives here". Set
        /// this when the synthesized callable is semantically distinct from a
        /// hand-written method (helpers, routes, DSL verbs, …).
        #[serde(default)]
        display: Option<HandlerDisplay>,
        /// Hide this symbol from the outline. Use for framework
        /// imports (Mojolicious::Lite's `get`/`post`/...) and other
        /// synthesized infrastructure that shouldn't clutter
        /// navigation — hover/gd/completion still work.
        #[serde(default)]
        hide_in_outline: bool,
        /// The return type is internal plumbing. Participates in
        /// chain resolution (`$app->admin->users` walks through it)
        /// but isn't rendered in completion / hover / inlay hints.
        /// Plugin's call — it knows whether its return type is a
        /// real user-facing class or a synthetic pass-through.
        #[serde(default)]
        opaque_return: bool,
        /// Outline-only identifier override. `name` stays authoritative
        /// for method resolution — a Mojo helper chained leaf needs
        /// `name: "create"` so `$c->users->create` resolves via the
        /// proxy — but in the outline the user wants to see the full
        /// dotted path `"users.create"`. Plugin sets this to the
        /// identifier part only; the core leads it with `verb`.
        #[serde(default)]
        outline_label: Option<String>,
        /// The call that registered the symbol, as written (`helper`).
        /// Listing views show `verb identifier`; see `Presentation::verb`.
        #[serde(default)]
        verb: Option<String>,
        /// The method returns the value written at this span, read at query
        /// time. `return_type` wins over it.
        #[serde(default)]
        returns_value: Option<Span>,
        /// The method returns what this bag attachment answers: Moo's
        /// `handles` names the remote method, which no span in the file
        /// spells. `return_type` wins over it.
        #[serde(default)]
        return_via_edge: Option<crate::model::witnesses::WitnessAttachment>,
        /// The attr this accessor PROJECTS (Moo `predicate`/`clearer`/
        /// custom `reader`/`writer` names derived from `has 'attr'`).
        /// Setting it enrolls the method in the attr's projection group:
        /// references from any group spelling include this accessor's
        /// call sites, and rename re-derives the name when the accessor
        /// embeds the attr (`has_size` → `has_extent`). One field — the
        /// whole group DX for plugins.
        #[serde(default)]
        attr: Option<String>,
        /// The value this method calls when it runs (a helper's callback,
        /// `cb.span`), written in place or held by a variable. The method
        /// returns what calling it returns, unless one of the fields above
        /// says otherwise, and an anonymous callback's keys are the
        /// method's named inputs.
        #[serde(default)]
        callable: Option<Span>,
        /// The method this one runs, named by a string (`use overload '-' =>
        /// 'minus'`): looked up on the object's own class, so a child's runs,
        /// with the call this one got. The fields above win over it.
        #[serde(default)]
        runs_method: Option<String>,
    },
    /// Synthesize a `HashKeyDef` for a constructor/stash/etc. key.
    HashKeyDef {
        name: String,
        owner: HashKeyOwner,
        span: Span,
        selection_span: Span,
    },
    /// Emit a `HashKeyAccess` reference targeting a def (typically emitted
    /// by a partner call site — e.g. `->emit('x')` references the def
    /// produced by `->on('x', sub {})`). The owner + name pair is how
    /// `refs_to_symbol` pairs accesses to their definition across files.
    HashKeyAccess {
        /// Key name (e.g. `"connect"`). This is the `target_name` on the Ref.
        name: String,
        owner: HashKeyOwner,
        /// Exact span of the key name — this is what cursor-at-token lookups
        /// match against, so it must be tight around the token.
        span: Span,
        access: AccessKind,
    },
    /// Emit an import-name reference at a span, pinned to a package — the
    /// plugin-facing equivalent of core's `qw(...)` / `-as` import-token refs
    /// (`emit_refs_for_strings`). A BYO exporter plugin uses it to make its own
    /// rename-spec tokens navigable, identically to core: emit the **remote**
    /// name with `package = Some(exporting_module)` so it renames with the
    /// source sub, and a renaming alias's **local** name with `package =
    /// Some(consuming_package)` so it forms a self-contained local group that
    /// never touches the exporter.
    ImportRef {
        name: String,
        #[serde(default)]
        package: Option<String>,
        span: Span,
    },
    /// Register a parent class on the current package. Used for
    /// `use Mojo::Base 'App'` style inheritance detection.
    PackageParent { package: String, parent: String },
    /// Register a named Handler on a class — a string-dispatched callable
    /// that isn't a Perl method. Multiple Handlers with the same
    /// (owner, name) stack instead of overriding. `dispatchers` is the
    /// set of method names that route to this handler by string (e.g.
    /// `["emit", "subscribe"]` for Mojo events). `params` is the
    /// handler sub's signature, used by signature help at call sites.
    /// `display` picks the LSP kind shown in outline/completion —
    /// routes are `Method`, events are `Event`, config keys are
    /// `Field`, etc. Plugin's call, not the core's.
    Handler {
        name: String,
        owner: HandlerOwner,
        dispatchers: Vec<String>,
        params: Vec<EmittedParam>,
        span: Span,
        selection_span: Span,
        #[serde(default)]
        display: HandlerDisplay,
        /// Hide from document outline (see Method variant).
        #[serde(default)]
        hide_in_outline: bool,
        /// Outline-only identifier override. `name` stays authoritative
        /// for dispatch lookups (a `->emit('ready')` DispatchCall
        /// matches Handlers by `name`), but the outline can show a
        /// richer identifier — e.g. a mojo-lite route uses this to
        /// prepend the HTTP verb ("GET /users/profile") so two
        /// handlers on the same path (GET + POST) don't look
        /// identical. Core leads it with `verb`.
        #[serde(default)]
        outline_label: Option<String>,
        /// The call that registered the handler, as written (`on`,
        /// `add_task`). See `Presentation::verb`.
        #[serde(default)]
        verb: Option<String>,
        /// The value the handler calls when it runs (`cb.span`): an
        /// anonymous callback's keys are the handler's named inputs.
        #[serde(default)]
        callable: Option<Span>,
        /// The rest of the handler's identity, read at query time off the
        /// plugin's own mark on a value (`HandlerQualifier`).
        #[serde(default)]
        qualifier: Option<QualifierRead>,
    },
    /// Emit a call-site reference for a Handler — e.g. the cursor is on
    /// `'ready'` in `$x->emit('ready', ...)`. `dispatcher` is the
    /// method name doing the dispatching so features can describe the
    /// call shape; `owner` pairs the access to its Handler def across
    /// files via `resolve::refs_to`.
    DispatchCall {
        /// Handler name (first string arg of the dispatch call).
        name: String,
        dispatcher: String,
        owner: HandlerOwner,
        /// Span of the handler-name token — tight so cursor lookups hit.
        span: Span,
        /// Where this call holds the arguments it passes the handler:
        /// their keys are the handler's named inputs.
        #[serde(default)]
        args: Option<HandlerArgs>,
        /// The qualifier the call names beside `name` (`alerts` in
        /// `url_for('alerts#list')`).
        #[serde(default)]
        qualifier: Option<String>,
    },
    /// "This call LOADS module `name` and passes it a config value."
    /// The caller-side half of loader-config param typing: the fact
    /// rides the calling file's FileAnalysis; enrichment of the LOADED
    /// module joins it with a `from_loader_config` param marker and
    /// types the param from the value at `config_span`.
    PluginLoad {
        name: String,
        #[serde(default)]
        config_span: Option<Span>,
        /// The namespace a bare `name` loads from, as `LoadVerb::namespace`.
        #[serde(default)]
        namespace: Option<String>,
    },
    /// Emit a MethodCall reference pointing at a named method on a known
    /// class. Used where a string or other expression represents a
    /// cross-file call — e.g. Mojolicious routes write
    /// `->to('Users#list')`, Catalyst writes `->forward('/users/list')`,
    /// DBIC has `->$relname(...)` patterns. The plugin parses the
    /// target out of its own domain syntax and surfaces it as a
    /// generic MethodCall ref; from that point on goto-def, references,
    /// rename, and hover work via the standard method-resolution path
    /// (with inheritance walk + workspace index).
    MethodCallRef {
        /// The method name (e.g. `"list"` from `"Users#list"`).
        method_name: String,
        receiver: CallReceiver,
        /// Span of the method-name token for cursor-precision features.
        /// Plugins often pass the whole string-literal span when they
        /// can't subspan cheaply; that's fine for goto-def.
        span: Span,
    },
    /// Emit a diagnostic at a span — the pluggable-lint channel. A
    /// pattern selects the sites, `on_match` decides, and the
    /// diagnostic rides `FileAnalysis.plugin.diagnostics` into the
    /// same publish path as native diagnostics (cache-durable, so
    /// workspace `--check` sees plugin lints on cached files too).
    /// `severity`: `"error"` / `"warning"` / `"info"` / `"hint"`. `code` is the editor-visible diagnostic code;
    /// the emitting plugin's id becomes the diagnostic source.
    Diagnostic {
        message: String,
        span: Span,
        #[serde(default = "default_diag_severity")]
        severity: LintSeverity,
        code: String,
    },
    /// Full control: emit an arbitrary Symbol.
    ///
    /// `return_type` lives at the action level (not on the
    /// `SymbolDetail`) since D1 of the bag-residual refactor: the
    /// per-symbol return type is bag-resident now, not a field on
    /// `SymbolDetail::Sub`. Plugins synthesizing typed callables
    /// (Mojolicious::Lite's `app`, etc.) populate this so the
    /// builder publishes the type into the bag at the same time it
    /// adds the symbol.
    Symbol {
        name: String,
        kind: SymKind,
        span: Span,
        selection_span: Span,
        detail: SymbolDetail,
        #[serde(default)]
        return_type: Option<InferredType>,
        /// Presentation policy — same vocabulary as `Method`/`Handler`
        /// (rides `Symbol.presentation`, never the detail).
        #[serde(default)]
        display: Option<HandlerDisplay>,
        /// Hide from listing views (see Method variant).
        #[serde(default)]
        hide_in_outline: bool,
        /// The call that registered the symbol (see Method variant).
        #[serde(default)]
        verb: Option<String>,
    },
    /// Declare a plugin namespace — a scope the plugin owns, with
    /// bridges describing how Perl-space expressions reach it. The
    /// builder collects namespaces declared via this action and
    /// places them in `FileAnalysis.plugin.namespaces`; lookups
    /// union entities from every namespace whose bridges match the
    /// Perl class at the cursor.
    ///
    /// Entities are `SymbolId`s — plugins emit `Method` / `Handler` /
    /// `Symbol` actions as usual to populate the symbol table, then
    /// reference their IDs here. Rhai plugins: index returned
    /// SymbolIds from `symbol_id(...)` helper (populated as of Phase 1).
    PluginNamespace {
        /// Plugin-generated unique identifier.
        id: String,
        /// Plugin-defined kind tag — `"app"`, `"minion"`, `"emitter"`, ….
        kind: String,
        /// Which Perl-space shapes reach this namespace.
        bridges: Vec<Bridge>,
        /// Names of entities the plugin emitted in this same dispatch.
        /// The builder resolves each name to every matching `Symbol`
        /// in the symbol table stamped with the same plugin's
        /// `Namespace::Framework { id }`. Fan-out-on-multiple-classes
        /// emissions (e.g. mojo-helpers' current_user on Controller
        /// AND Mojolicious) all land in the same namespace via one
        /// name lookup — plugins don't have to track SymbolIds.
        #[serde(default)]
        entity_names: Vec<String>,
        /// Span the plugin is registering at — typically the
        /// registration call (`$app->plugin('Minion', ...)` etc.).
        decl_span: Span,
    },
    // ==== Builder side-effects ====
    // These reach into builder internals rather than adding to the
    // serialized graph. They work, but they're the exception, not
    // the pattern — expand the data vocabulary before adding new ones.

    /// Synthesize an `Import` for names a framework pulls into scope at
    /// import time. `use Mojolicious::Lite` monkey-patches `get`, `post`,
    /// `helper`, ... into the caller as thin pass-throughs to real
    /// methods on `Mojolicious::Routes::Route` and `Mojolicious` — the
    /// plugin emits this so hover/gd/sig-help on those names flow through
    /// the existing imported-function resolution path to the real
    /// source module (no fabricated docs).
    ///
    /// `imported_symbols` supports renaming imports: `del` in
    /// Mojolicious::Lite is really `delete` on Route, so the plugin
    /// emits `ImportedSymbol::renamed("del", "delete")`. Same-name
    /// imports (the common case) use `ImportedSymbol::same(name)`.
    ///
    /// A keyword the `use` installs with no producer sub behind it
    /// (Dancer2's `get`) is a symbol with `keyword: true` on a row for
    /// the `use`d module; where its names begin is `input_keys()`'s.
    ///
    /// `span` is the `use` statement's span — used for gd's "jump to
    /// use statement" branch and for range-based diagnostics.
    Import {
        module_name: String,
        imported_symbols: Vec<crate::model::file_analysis::ImportedSymbol>,
        span: Span,
    },

    /// Declare a package global of the current package, as `our` does:
    /// `use vars qw($x)` names `$x` at its word. `name` is sigiled and
    /// unqualified; `span` is the word declaring it. The variable is
    /// Perl's, not the plugin's — it lands in the language namespace and
    /// resolves like any `our`.
    PackageVariable { name: String, span: Span },

    /// From the end of `span` to the end of its enclosing scope, every
    /// variable must (`required`) or need not be declared: `use strict`,
    /// `no strict 'vars'`, and the modules that turn strict on for their
    /// importer (`frameworks/strict.rhai`).
    RequireDeclaration { required: bool, span: Span },

    /// From the end of `span` to the end of its enclosing scope, the
    /// lexical pragma bit `hint` is on (or off): `no autovivification`'s
    /// categories (`frameworks/autovivification.rhai`). `RequireDeclaration`
    /// is the same switch for `strict 'vars'`.
    Hint { hint: crate::model::file_analysis::LexicalHint, on: bool, span: Span },

    /// Once the file is compiled, the names the current package imported
    /// are gone from it: a plain call still runs them, a method call does
    /// not find them (`frameworks/namespace-clean.rhai`). `reach` says which
    /// imports, by where they are written against `span`; `names` which of
    /// their names.
    CleanImports {
        reach: crate::model::file_analysis::CleanReach,
        names: crate::model::file_analysis::CleanedNames,
        span: Span,
    },

    /// `variable`, in the innermost scope holding `at`, holds the value
    /// of the expression at `value`: an edge, so the variable has whatever
    /// type that expression has where it is asked, with the index in hand.
    /// What a callee passes its callback is a `callback_contracts()` entry,
    /// never this: `at` names a scope only for a callback written in place.
    /// Mojo's emitter passes itself to every handler:
    /// `$app->minion->on(worker => sub ($minion, $worker) {…})` makes
    /// `$minion` hold `$app->minion`.
    VarHolds {
        variable: String,
        at: Span,
        value: Span,
    },

    /// Inject a `use` statement as if it appeared in source at `span`.
    /// Equivalent in every respect to the user having written
    /// `use <module> <args>` at that point — same plugin dispatch,
    /// same framework detection, same Import/Module symbol emission,
    /// same `package_uses` / `package_parents` / keyword-row writes.
    ///
    /// Powers "style kits" (`Import::Base` subclasses, `ToolKit`,
    /// company-wide `use Co::Base -Class` shims) — a single user-facing
    /// `use` line collapses a dozen real `use`s, and the LSP needs to
    /// see those reals to make `has`, `with`, `extends`, etc. work.
    /// Kit plugins react to the user's outer use via `on_use`, then
    /// emit one `SyntheticUse` per inner real-use the kit performs.
    ///
    /// Re-entry is the point: the synthetic re-dispatches every
    /// applicable `on_use` hook, including the emitting plugin's own.
    /// `Builder.use_dedup` breaks cycles by
    /// `(package, module, args, imports)`.
    ///
    /// All four fields mirror what `visit_use` extracts from a real
    /// CST node, so the synthetic path is call-compatible with the
    /// real path's worker — no `synthetic: bool` flag inside the
    /// builder.
    ///
    /// **Provenance.** The synthesized Module symbol carries the
    /// emitting plugin's `Namespace::Framework { id }` tag (vs. real
    /// `use` lines, whose Module symbol stays on `Namespace::Language`).
    /// `--dump-package` / outline / completion filters use the
    /// namespace channel to surface "this came from plugin X" for
    /// every other plugin-emitted symbol; SyntheticUse joins the same
    /// channel. Anything downstream of the synthetic (re-entered
    /// `on_use` hooks, has-synthesizers, etc.) gets its OWN emitter's
    /// id through the regular `apply_emit_action` path — so a
    /// `co-base → Moo → has` chain ends up with the Module tagged
    /// `co-base` and each synthesized accessor tagged `moo`.
    ///
    /// **Known limitation: `use constant`.** `accumulate_use_constant`
    /// reads the value side of the fat-comma pair from the CST. A
    /// synthetic `SyntheticUse { module: "constant", ... }` has no
    /// source to scan, so the constant table does NOT get populated —
    /// the rest of the use-handling (Module symbol, package_uses,
    /// Import entry, plugin re-dispatch) still runs. Kit plugins
    /// that need to inject constants should request a dedicated
    /// `EmitAction::ConstantString { name, values }` (not yet
    /// available — add when a real plugin needs it).
    SyntheticUse {
        module: String,
        /// Raw arg tokens, exactly as `extract_mojo_base_args` would
        /// produce from a real CST. Includes barewords like `-Class`
        /// and quoted parents like `'Mojolicious::Plugin'`.
        #[serde(default)]
        args: Vec<String>,
        /// qw-style imports (the named-symbol list a real
        /// `extract_use_import_list` would yield).
        #[serde(default)]
        imports: Vec<String>,
        /// Span the synthetic use is "attributed to" — typically the
        /// emitting plugin's `ctx.span` (the original real `use` that
        /// triggered the kit expansion).
        span: Span,
    },
}

/// An expression an emission points at, for something to read later.
#[derive(Debug, Clone, Copy)]
pub(crate) enum NamedExpr {
    /// Read for its value.
    Value(Span),
    /// Read as what a method is called on, where `Worker` is the class of
    /// that name.
    Receiver(Span),
}

impl EmitAction {
    /// The expressions the action points at. Each carries its witness
    /// whatever else in the file reads it. Every action has an arm, so a new
    /// one is placed here.
    pub(crate) fn named_exprs(&self) -> Vec<NamedExpr> {
        use NamedExpr::{Receiver, Value};
        fn owned(owner: Option<&HandlerOwner>) -> Option<NamedExpr> {
            match owner? {
                HandlerOwner::Receiver(r) => Some(Receiver(r.at)),
                HandlerOwner::Class(_) | HandlerOwner::Rail(_) => None,
            }
        }
        match self {
            EmitAction::SetRouteBase { at, .. } | EmitAction::Brand { at, .. } => vec![Value(*at)],
            EmitAction::Method { returns_value, callable, .. } => {
                returns_value.iter().chain(callable).copied().map(Value).collect()
            }
            EmitAction::Handler { owner, callable, qualifier, .. } => {
                owned(Some(owner)).into_iter().chain(callable.map(Value)).chain(qualifier.as_ref().map(|q| Value(q.at))).collect()
            }
            EmitAction::DispatchCall { owner, .. } => owned(Some(owner)).into_iter().collect(),
            EmitAction::HashKeyDef { owner, .. } | EmitAction::HashKeyAccess { owner, .. } => {
                owned(owner.owning_handler()).into_iter().collect()
            }
            EmitAction::Symbol { detail, .. } => owned(detail.owning_handler()).into_iter().collect(),
            EmitAction::PluginLoad { config_span, .. } => config_span.iter().copied().map(Value).collect(),
            EmitAction::MethodCallRef { receiver, .. } => match receiver {
                CallReceiver::At(at) => vec![Receiver(*at)],
                CallReceiver::Mark { at, .. } => vec![Value(*at)],
                CallReceiver::Class(_) | CallReceiver::Bridged { .. } => Vec::new(),
            },
            EmitAction::VarHolds { value, .. } => vec![Value(*value)],
            EmitAction::ImportRef { .. }
            | EmitAction::PackageParent { .. }
            | EmitAction::Diagnostic { .. }
            | EmitAction::PluginNamespace { .. }
            | EmitAction::Import { .. }
            | EmitAction::PackageVariable { .. }
            | EmitAction::RequireDeclaration { .. }
            | EmitAction::Hint { .. }
            | EmitAction::CleanImports { .. }
            | EmitAction::SyntheticUse { .. } => Vec::new(),
        }
    }
}

// ---- Query-declared capture (patterns) ----
//
// A plugin declares the shapes
// it cares about as tree-sitter queries; core runs them post-walk and
// hands each match to `on_match` with only the projections that
// pattern asked for. The emit vocabulary (`EmitAction`) is unchanged.

/// A self-verification snippet for a pattern — `--plugin-check` (and
/// unit tests) parse `src` with the pattern's grammar and assert the
/// match count (and, optionally, capture texts). The answer to the
/// query medium's silent-match-nothing failure mode.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatternExpect {
    pub src: String,
    pub matches: usize,
    #[serde(default)]
    pub captures: std::collections::HashMap<String, String>,
}

/// A plugin-declared item of interest: a tree-sitter query plus, per
/// capture name, the projections (decision-ready views) the plugin
/// wants computed for matched nodes. `text` and `span` are always
/// included; everything else is opt-in so cost tracks declared need.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatternSpec {
    pub name: String,
    /// Tree-sitter query source. Standard text predicates (`#eq?`,
    /// `#match?`, `#any-of?`, …) are evaluated by the query engine at
    /// match time, structural ones (`#has-parent?`, `#has-ancestor?` and
    /// their `not-` forms) by the dispatcher; `#receiver-isa?` is deferred
    /// to query time. Any other predicate fails the compile.
    pub query: String,
    /// capture name → the views of it to compute.
    #[serde(default)]
    pub projections: std::collections::HashMap<String, Vec<Projection>>,
    /// The capture holding the receiver of the call the pattern matches. A
    /// pattern that names one says what its match emits belongs to the
    /// receiver's class: where the plugin's triggers do not fire for the
    /// package, the match waits, and it applies once the index types the
    /// receiver to a class that answers the plugin's class triggers —
    /// with the handlers it registers owned by that class.
    #[serde(default)]
    pub receiver: Option<String>,
    /// The matched call's arguments, handed over by place. A query finds
    /// the call and captures its `arguments:` whole; it never matches
    /// inside them, because how arguments are written (one or a list, `=>`
    /// or `,`, a redundant paren) is the host's to read.
    #[serde(default)]
    pub bind_args: Option<ArgBinding>,
    #[serde(default)]
    pub expect: Vec<PatternExpect>,
}

impl PatternSpec {
    /// Every capture the spec speaks of is one its query makes or `bind_args`
    /// does: a misspelt one would never hold anything, and say nothing.
    pub(crate) fn check(&self) -> Result<(), String> {
        let made = query_captures(&self.query);
        let known = |name: &str| made.contains(&name);
        if let Some(bind) = &self.bind_args {
            bind.check()?;
            if !known(&bind.of) {
                return Err(format!("bind_args: the query has no capture `@{}`", bind.of));
            }
        }
        if let Some(name) = self.receiver.as_deref().filter(|r| !known(r)) {
            return Err(format!("receiver: the query has no capture `@{name}`"));
        }
        let bound = |name: &str| self.bind_args.as_ref().is_some_and(|b| b.names.contains_key(name));
        match self.projections.keys().find(|name| !known(name) && !bound(name)) {
            Some(name) => Err(format!("projections: no capture `@{name}` in the query or in bind_args")),
            None => Ok(()),
        }
    }
}

/// The capture names a tree-sitter query's source writes. Read off the text
/// because compiling the bundled queries takes hundreds of milliseconds and
/// happens after the registry is installed (`KeyedCell`).
fn query_captures(query: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = query;
    while let Some(at) = rest.find(['"', ';', '@']) {
        let (opener, after) = rest[at..].split_at(1);
        let skipped = match opener {
            ";" => after.find('\n').unwrap_or(after.len()),
            "\"" => {
                let mut escaped = false;
                let close = after.find(|c| {
                    let closes = c == '"' && !escaped;
                    escaped = c == '\\' && !escaped;
                    closes
                });
                close.map_or(after.len(), |i| i + 1)
            }
            _ => {
                let end = after
                    .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.')))
                    .unwrap_or(after.len());
                names.push(&after[..end]);
                end
            }
        };
        rest = &after[skipped..];
    }
    names
}

/// A view of a captured node, computed because a pattern asked for it. Each
/// fills the `CaptureData` field of the same name, which says what it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Projection {
    Str,
    Strs,
    ContentSpan,
    Shape,
    SubParams,
    List,
    IsPackageReceiver,
    Args,
    Elements,
    CallArgs,
    RefSubName,
    CallName,
    Isa,
}

/// Each name in `names` becomes a capture holding the call's argument at
/// that place, with the projections declared for the name. An argument the
/// call does not have, or whose place it does not say (`f(@rest, $x)` has no
/// second value anyone can count to), leaves its capture absent, like an
/// optional capture that did not match.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArgBinding {
    /// The capture on the call's `arguments:` field.
    pub of: String,
    pub names: std::collections::BTreeMap<String, SlotPlace>,
}

impl ArgBinding {
    /// A name holds one argument, so its place must name one.
    pub(crate) fn check(&self) -> Result<(), String> {
        match self.names.iter().find(|(_, place)| !place.names_one()) {
            Some((name, _)) => Err(format!("bind_args: `{name}` is one argument, at `from_start` or `from_end`")),
            None => Ok(()),
        }
    }
}

fn default_diag_severity() -> LintSeverity {
    LintSeverity::Warning
}

/// One captured node, projected. `text` + `span` are always present;
/// the rest are populated only when the pattern declared the matching
/// projection (undeclared fields serialize as unit on the Rhai side).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureData {
    pub text: String,
    pub span: Span,
    /// Projection `str` — constant-folded string value (literals,
    /// barewords, constant-table-resolved vars).
    #[serde(rename = "str", default)]
    pub string_value: Option<String>,
    /// Projection `strs` — every fold candidate (loop/`qw` fan-out).
    #[serde(rename = "strs", default)]
    pub string_values: Vec<String>,
    /// Projection `content_span` — inside-the-quotes span of a string
    /// literal.
    #[serde(default)]
    pub content_span: Option<Span>,
    /// Projection `shape` — one-level value-shape classification.
    #[serde(rename = "shape", default)]
    pub value_shape: Option<ValueShape>,
    /// Projection `sub_params` — anon-sub param list.
    #[serde(default)]
    pub sub_params: Vec<EmittedParam>,
    /// Projection `list` — the node's flat `(name, span)` string list
    /// (string-literal content, barewords, autoquoted keys, `qw` words,
    /// foldable constants; hashrefs/coderefs carry no name). A list-DSL
    /// plugin reads its column / export names tree-free.
    #[serde(default)]
    pub list: Vec<(String, Span)>,
    /// Projection `is_package_receiver` — this node is the current
    /// package itself (`__PACKAGE__->m(...)` / `CurrentClass->m(...)`),
    /// the class-level-call fact declaration DSLs gate on.
    #[serde(default)]
    pub is_package_receiver: Option<bool>,
    /// Projection `args` — the node's flattened call arguments as full
    /// `ArgInfo`s. The TRANSITION projection: ported plugins keep
    /// `classified_pairs`-style bodies verbatim, then slim down onto
    /// the narrower projections.
    #[serde(default)]
    pub args: Vec<ArgInfo>,
    /// Projection `elements` — when this node is a `{…}` / `[…]` literal,
    /// its elements in written order, flat.
    #[serde(default)]
    pub elements: Vec<ArgInfo>,
    /// Projection `call_args` — when this node is itself a call, its
    /// arguments by place.
    #[serde(default)]
    pub call_args: Vec<ArgInfo>,
    /// Projection `ref_sub_name` — the referenced sub name when this
    /// node is a refgen of a named sub (`\&foo`, `\&Foo::bar`).
    #[serde(default)]
    pub ref_sub_name: Option<String>,
    /// Projection `call_name` — when this node is itself a CALL
    /// (`get('/x')->to(...)`'s receiver), the called function's name.
    /// A generic syntax fact; plugins match their own DSL verbs.
    #[serde(default)]
    pub call_name: Option<String>,
    /// Projection `isa` — the resolved `isa` option type in a
    /// `has`-style option tail (string vocabulary via the framework
    /// mode, constructor calls via the `type_constraint_*` fold).
    #[serde(default)]
    pub isa: Option<InferredType>,
}

/// A capture's value in a match: scalar for `One`/`ZeroOrOne`
/// quantifier positions, an array under `*`/`+` quantifiers. The
/// cardinality comes from `Query::capture_quantifiers` — statically
/// known per pattern, so plugins never branch on it at runtime.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CaptureValue {
    Many(Vec<CaptureData>),
    One(Box<CaptureData>),
}

/// What `on_match` sees: the pattern that fired, the match extent, the
/// enclosing package context at the match site, and the projected
/// captures. No node access — rule #1 holds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchContext {
    pub pattern: String,
    /// Union of the match's capture spans — for a pattern with a root
    /// capture (`… ) @call`), this is that node's span.
    pub span: Span,
    pub package: Option<String>,
    pub package_parents: Vec<String>,
    pub package_uses: Vec<String>,
    pub captures: std::collections::HashMap<String, CaptureValue>,
}

// ---- Plugin trait ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Trigger {
    /// Fire when the current package has `use MODULE`. Exact match on the
    /// module argument of `use`.
    UsesModule(String),
    /// Fire when the current package inherits this class, directly or
    /// through others, in this file or across the project.
    ClassIsa(String),
    /// Fire when a class the current package inherits is this one or in its
    /// namespace (`DBIx::Class::Core` under `DBIx::Class`): a framework's
    /// shipped bases count where the framework itself is not installed.
    ClassUnder(String),
    /// Unconditional — useful for plugins that do their own checks in hooks.
    Always,
}

impl Trigger {
    /// What the trigger asks of the classes the package inherits; `None`
    /// for one that asks nothing of them.
    pub fn ancestor_test(&self) -> Option<crate::model::file_analysis::AncestorTest> {
        use crate::model::file_analysis::AncestorTest;
        match self {
            Trigger::ClassIsa(class) => Some(AncestorTest::Is(class.clone())),
            Trigger::ClassUnder(namespace) => Some(AncestorTest::Under(namespace.clone())),
            Trigger::UsesModule(_) | Trigger::Always => None,
        }
    }
}

/// A plugin-declared "`use MODULE` gives the consuming package
/// Moo-family `has` semantics" fact: the module name, which flavor's
/// rules apply (`"Moo"` / `"Moose"` — the flavor vocabulary is core's,
/// since it names core synthesis behavior; the module→flavor mapping is
/// the open, plugin-owned part), and the keyword surface the module
/// exports into the consumer (`has`, `with`, role-only `requires`,
/// MooX's `option`, …). The builder bakes the union at plugin load and
/// `visit_use` looks modules up — core holds no module list. Mojo::Base
/// is deliberately not declarable here: its `-base` gate is structural,
/// not a name match.
///
/// `base` is the class the module makes the consumer inherit from
/// (`Moo` → `Moo::Object`): a real parent edge, appended after the walk
/// unless the package `extends` something, which replaces it as it does
/// at runtime. A role maker names none.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FrameworkModeMaker {
    pub module: String,
    pub flavor: String,
    #[serde(default)]
    pub imports: Vec<String>,
    #[serde(default)]
    pub base: Option<String>,
    /// Callables whose input is another's in a package this module makes
    /// (Moo's `BUILDARGS` and `BUILD` take what `new` is called with).
    #[serde(default)]
    pub inputs: Vec<InputAlias>,
    /// The `has` option that spells an attribute's constructor key in place
    /// of its name (Moo's `init_arg`); `undef` there means no key.
    #[serde(default)]
    pub ctor_key_option: Option<String>,
}

/// In a package a framework makes, the input of callable `from` at `slot`
/// is callable `to`'s named input: a key one reads is a key the other is
/// called with.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InputAlias {
    pub from: String,
    #[serde(default)]
    pub slot: crate::model::file_analysis::InputSlot,
    pub to: String,
}

/// A library function that reports what a reference is (Scalar::Util's
/// `reftype` / `blessed`): its result is a `RefTagOf` tag, so comparing it
/// to a literal guards the operand. Fires only where the file imported the
/// name from `module` or called it fully qualified — a `sub blessed` of
/// one's own is just a sub.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RefTagFunction {
    pub module: String,
    pub name: String,
    pub tag: crate::model::file_analysis::RefTagFn,
}

/// The prototype a module gives subs it generates at import, where no
/// declaration in source states it (Type::Library builds `sub ArrayRef (;$)`
/// for each constraint). `prototype` is the text between the parentheses.
/// A file that `use`s `module` parses a parenless call of one of `names`
/// by it, unless the file declares a sub of that name itself.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModulePrototypes {
    pub module: String,
    pub prototype: String,
    pub names: Vec<String>,
}

/// A spelling of a type library's check functions: Type::Library gives every
/// constraint `X` it declares the companions `is_X` (true when its argument
/// passes) and `assert_X` (dies unless it does), so a call to `<prefix>X`
/// imported from a library guards its operand as whatever that library's `X`
/// constrains. An `asserts` spelling dies when the check fails, so the
/// statement it heads also guards what follows it. Fires only where the file
/// imported the name or called it fully qualified, like [`RefTagFunction`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TypeCheckFunction {
    pub prefix: String,
    #[serde(default)]
    pub asserts: bool,
}

/// A method of a type-constraint VALUE that checks its argument
/// (Type::Tiny's `$type->check($x)` / `$type->assert_valid($x)`): a call
/// guards the argument as whatever the receiver constrains. The receiver's
/// type decides, so a `check` on anything but a constraint proves nothing.
/// `asserts` as for [`TypeCheckFunction`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TypeCheckMethod {
    pub name: String,
    #[serde(default)]
    pub asserts: bool,
}

/// What a passing check function proves about its operand.
#[derive(Debug, Clone, PartialEq)]
pub enum CheckedConstraint {
    /// A constraint a plugin's vocabulary owns (Types::Standard's `Int`),
    /// folded to its inner type without reading the library.
    Proves(crate::model::file_analysis::InferredType),
    /// The constraint `name` the library `library` declares: what it
    /// constrains is answered when asked, from the library's own source.
    Declared { library: String, name: String },
}

/// A call's [`TypeCheckFunction`] resolved against the library it names.
/// Folding calls into the plugin, so the registry memoizes it
/// ([`PluginRegistry::type_check`]), never per file.
#[derive(Debug, Clone, PartialEq)]
pub struct TypeCheck {
    pub constraint: CheckedConstraint,
    pub asserts: bool,
}

/// A plugin-asserted return type for a known sub/method. Plugins ship
/// these as a static manifest (`overrides()` on the trait, `fn
/// overrides()` at the top of a `.rhai` script) for cases where
/// inference can't, or shouldn't, reach the right answer — Mojolicious'
/// `_route` returns `$self` via an array slice the inference engine
/// doesn't model, for example.
///
/// Overrides are NOT gated by triggers. They're consulted during every
/// build's post-pass; if a local symbol matches the target, the
/// override wins over whatever inference produced (with provenance
/// recorded in `FileAnalysis.type_provenance` for debugging).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypeOverride {
    pub target: OverrideTarget,
    /// What a call returns; absent when the override states only how a
    /// call ends.
    #[serde(default)]
    pub return_type: Option<OverrideReturn>,
    /// Free-form prose surfacing in `TypeProvenance::PluginOverride.reason`.
    /// Read by humans only — keep it explanatory ("returns $self via
    /// the @_-shift / array-slice idiom that inference doesn't model").
    pub reason: String,
    /// How a call ends (`ends: ["unwinds"]` for a framework's `throw`),
    /// so core never knows the name (`docs/adr/cfg-tier.md` §Effects).
    #[serde(default)]
    pub ends: Option<Vec<OverrideEnds>>,
}

/// One way a call may end, as a manifest spells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverrideEnds {
    Completes,
    Unwinds,
    Exits,
}

impl OverrideEnds {
    /// The set a manifest's list states.
    pub fn set(list: &[OverrideEnds]) -> crate::model::witnesses::Ends {
        use crate::model::witnesses::Ends;
        list.iter().fold(Ends::empty(), |acc, e| {
            acc | match e {
                OverrideEnds::Completes => Ends::COMPLETES,
                OverrideEnds::Unwinds => Ends::UNWINDS,
                OverrideEnds::Exits => Ends::EXITS,
            }
        })
    }
}

/// What an override says a call returns: a type, a `ReturnExpr` that the
/// call site substitutes into (`#{ ReceiverOr: #{ ClassName: "X" } }` returns
/// the receiver itself, marks and all), or one arm per caller demand. A type
/// and an expression are untagged, so a manifest spells a plain type bare;
/// the two enums' variant names are disjoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum OverrideReturn {
    /// One arm per caller demand: `#{ ByDemand: #{ list: …, scalar: … } }`.
    ByDemand(DemandArms),
    #[serde(untagged)]
    Type(InferredType),
    #[serde(untagged)]
    Expr(crate::model::witnesses::ReturnExpr),
}

impl OverrideReturn {
    /// The witness a call's value is stated by, for the returns a call
    /// reads whatever its demand. Demand arms are read where the demand
    /// is known (`PluginRegistry::demand_arms`), so they state none here.
    pub fn payload(&self) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::witnesses::WitnessPayload;
        match self {
            OverrideReturn::Type(t) => Some(crate::model::witnesses::StatedType::from_plugin(t.clone()).into()),
            OverrideReturn::Expr(e) => Some(WitnessPayload::ReturnExpr(e.clone())),
            OverrideReturn::ByDemand(_) => None,
        }
    }
}

/// What a method returns under each demand its caller puts on it. An absent
/// arm is no claim: inference answers that demand. The demand set is closed;
/// a manifest naming another is refused at load.
///
/// `list` states the values (`#{ Operator: #{ ListOf: T } }`, each one a
/// `T`); `scalar` the one value. A call whose demand is not known reads
/// neither as a default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DemandArms {
    #[serde(default)]
    pub list: Option<crate::model::witnesses::ReturnExpr>,
    #[serde(default)]
    pub scalar: Option<crate::model::witnesses::ReturnExpr>,
}

/// The demand a caller puts on a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Demand {
    /// The call's one value (`my $x = $rs->all`, a chain's receiver).
    Scalar,
    /// The list the call yields (`my ($a, $b) = $rs->all`).
    List,
}

/// A demand arm as core reads it: the class-keyed member it answers for,
/// and what that member yields under `demand`. Lowered from an override's
/// `DemandArms` when the plugin registers, so core never reads the
/// manifest spelling (`docs/adr/plugin-system.md` §Demand arms).
#[derive(Debug, Clone, PartialEq)]
pub struct DemandArm {
    pub plugin: String,
    pub class: String,
    pub name: String,
    pub demand: Demand,
    pub expr: crate::model::witnesses::ReturnExpr,
}

impl DemandArm {
    /// The arms an override declares, as core reads them. Only a method's
    /// arms are read: a free sub's call has no class to key them by.
    fn lowered(plugin: &str, ov: &TypeOverride) -> Vec<DemandArm> {
        use crate::model::witnesses::ReturnExpr;
        let (Some(OverrideReturn::ByDemand(arms)), OverrideTarget::Method { class, name }) = (&ov.return_type, &ov.target)
        else {
            return Vec::new();
        };
        let arm = |demand, expr: ReturnExpr| DemandArm {
            plugin: plugin.to_string(),
            class: class.clone(),
            name: name.clone(),
            demand,
            expr,
        };
        let list = arms.list.iter().map(|e| arm(Demand::List, e.clone()));
        arms.scalar.iter().map(|e| arm(Demand::Scalar, e.clone())).chain(list).collect()
    }
}

/// A plugin-declared "this method dispatches the handler named in `slot`,
/// when its receiver is the slot's class or a subclass" rule. Unlike a
/// trigger-gated pattern — which fires only when the *file*'s triggers
/// match and can't see cross-file inheritance — a dispatch verb
/// is resolved at **enrichment** time, against the receiver's actual
/// (cross-file-resolved) class. So `$minion->enqueue('T')` lights up
/// wherever a `$minion` typed as a Minion subclass is in scope, no matter
/// what `use` statements the surrounding file has. The builder records a
/// provisional candidate for every call of the slot's method; enrichment keeps
/// the ones whose receiver isa the slot's class and pairs them to the
/// `owner` Handler.
///
/// Like `overrides`, this manifest is NOT trigger-gated — it's read from
/// every loaded plugin and unioned.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchVerb {
    /// The method that dispatches, and where its call writes the handler's
    /// name.
    pub slot: Slot,
    /// The class whose handlers the name is looked up in: usually the
    /// slot's own, but a verb on one class can dispatch into another's.
    pub owner: String,
}

/// A plugin-declared "this declarator-position macro is an attribute, and
/// here is what it SIGNALS" rule. The motivating case is C++ export/visibility
/// macros (`class Q_CORE_EXPORT Foo {...}`): the heuristic in
/// `cpp_reparse::strip_declarator_macros` already RECOVERS the class behind any
/// unknown macro (the blunt safety net), but it discards the macro's meaning. A
/// plugin declares the known macros and their signal so the recovered class
/// carries it as an annotation (`Symbol.attributes`). `signal` is a free string
/// (`"exported"`, `"deprecated"`, …) — the open vocabulary lives in the plugin,
/// not core (rule #10).
///
/// Like `overrides` / `dispatch_verbs`, this manifest is NOT trigger-gated —
/// it's read from every loaded plugin and unioned.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttributeMacro {
    /// The macro token in declarator position (`Q_CORE_EXPORT`, `Q_DEPRECATED`).
    pub name: String,
    /// What the macro signals about the declaration it decorates
    /// (`"exported"`, `"deprecated"`). Stored verbatim on the class symbol.
    pub signal: String,
}

/// A method that LOADS a module, naming it in a positional string
/// argument — `$app->plugin('X')`, `$app->plugin($_) for qw/A B/`.
/// Recognized TRIGGER-INDEPENDENTLY (like `DispatchVerb`): the load
/// happens on the receiver app regardless of the enclosing file's
/// class — a `Mojolicious::Plugin` subclass, never an app, for the
/// whole nested-plugin cascade. A load holds until its receiver isa
/// the slot's class, settled at query time with the reader's index
/// (`FileAnalysis::settled_loads`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadVerb {
    /// The method that loads, and where its call names what it loads. The
    /// value it configures the load with is the argument after.
    pub slot: Slot,
    /// The namespace a bare plugin name loads from (`plugin 'Minion'`
    /// loads `Mojolicious::Plugin::Minion`); a qualified name loads
    /// itself.
    #[serde(default)]
    pub namespace: Option<String>,
}

/// One extracted parameter of a parametric type-constraint constructor
/// (`InstanceOf['Foo']` → one param with `string: "Foo"`). The builder
/// fills exactly one of the two fields per param (rule #1 — it walked the
/// node so the plugin doesn't have to): `string` for a string-literal
/// param (class names, enum values), `ty` for a nested type param (`Int`,
/// `InstanceOf[...]`, …) once nesting is resolved. Handed to
/// `type_constraint_inner` so the plugin folds however many params there
/// are into the constrained inner type.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConstraintParam {
    #[serde(default)]
    pub string: Option<String>,
    #[serde(default)]
    pub ty: Option<InferredType>,
}

/// A plugin-declared parameter type for a role-contract method: "in a class
/// that does `in_role`, the sub `method`'s parameter at index `param` has type
/// `ClassName(type_class)`." The motivating case is a framework role whose
/// required method has a typed argument the source can't express — e.g.
/// `GenericCo::Upgrade::OneTime`'s `sub run_upgrade ($self, $app)`, where `$app`
/// is the `Mojolicious` app. The builder applies this at the sub-declaration
/// walk (the one place that sees a sub's params, rule #1), pushing a Variable
/// type constraint for the param — the same mechanism `detect_first_param_type`
/// uses for `$self`. See `docs/adr/plugin-system.md` (`param_types()`).
/// `param` counts the values the sub receives, its invocant included, as a
/// contract's `passes` does. What a callee passes a callback
/// (`$job` in a Minion task) is a [`CallbackContract`]; this manifest is
/// the selector for a sub the framework calls because a class declares it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParamType {
    /// Method name to match. `None` matches every method in the class —
    /// the "any action in a controller" case (Catalyst `$c`, PSGI handlers).
    /// Plugin authors express this by omitting the `method` key in Rhai.
    #[serde(default)]
    pub method: Option<String>,
    /// The enclosing package must do/inherit this role/class (matched against
    /// the package's resolved ancestry — `with` / `extends` / `isa` / `does`).
    pub in_role: String,
    /// The parameter that takes the value at this place, `from_start` only:
    /// how many values a caller passes is not the sub's to say.
    pub param: SlotPlace,
    pub type_class: String,
    /// Gate the rule on the sub carrying a declaration attribute (`:Local`,
    /// `:Chained`, `:Args`, …). The Catalyst `$c` case: only *action* methods
    /// receive the context object, and the only honest signal separating an
    /// action from a plain helper is the attribute. A wildcard `param: 1` rule
    /// without this gate types the 2nd param of EVERY sub in the controller —
    /// `$page` in a pagination helper, `$path` in a request builder — all
    /// falsely `Catalyst`. Plugins set `requires_action_attr: true` in Rhai;
    /// `ACCEPT_CONTEXT`/`COMPONENT` (Models, which have no attribute) stay as
    /// *named* rules that don't set this.
    #[serde(default)]
    pub requires_action_attr: bool,
    /// Sub names the framework dispatches by NAME alone, with no attribute —
    /// they pass this rule's `requires_action_attr` gate anyway. Catalyst's
    /// private actions (`begin`/`end`/`auto`/`default`/`index`) are the
    /// motivating set. Per-rule, plugin-declared: the framework owns its
    /// vocabulary (rule #10), and another plugin's attribute-gated rule
    /// never inherits names it didn't ask for.
    #[serde(default)]
    pub implicit_action_names: Vec<String>,
    /// The param's REAL type is whatever value the loader call passed
    /// (`plugin 'X', {...}` → register's `$conf`): enrichment joins
    /// the callee-side marker this mints with caller-side
    /// `PluginLoad` facts and pushes the gathered shape. `type_class`
    /// stays as the static fallback (HashRef for Mojo's `$conf`) —
    /// the bag's structure-dominates-rep subsumption prefers the
    /// gathered shape when both land.
    #[serde(default)]
    pub from_loader_config: bool,
}

/// One argument of one callable: the address every manifest that speaks of
/// an argument uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    /// The callable. A sub a module's `use` binds is `Sub` with the package
    /// the import names; a `Method` is the slot for every class that
    /// inherits it, decided where the call's receiver is typed.
    pub target: OverrideTarget,
    /// Which argument, the receiver left out.
    pub place: SlotPlace,
}

impl Slot {
    /// The class and name of the method the slot is an argument of; `None`
    /// for a free sub's.
    pub fn method(&self) -> Option<(&str, &str)> {
        match &self.target {
            OverrideTarget::Method { class, name } => Some((class, name)),
            OverrideTarget::Sub { .. } => None,
        }
    }

    /// A place that no argument is ever at says nothing.
    pub(crate) fn check(&self) -> Result<(), String> {
        match (self.place, &self.target) {
            (SlotPlace::Any(false), _) => Err(format!("`any: false` names no argument of {:?}", self.target)),
            (SlotPlace::NamesAfter(_), OverrideTarget::Method { .. }) => {
                Err(format!("`names_after` is for a keyword an import installs, not {:?}", self.target))
            }
            _ => Ok(()),
        }
    }
}

/// Keys a framework method reads from the hash passed in `slot`, with
/// their docs (`input_keys()` manifest).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputKeys {
    pub slot: Slot,
    pub keys: Vec<InputKey>,
}

/// What a callable passes to the callable it is handed in `slot`
/// (`callback_contracts()` manifest). Core binds every value holding a
/// callable that reaches the slot (`sub {...}`, `\&name`, a variable) and
/// types that callable's parameters, where they are read.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallbackContract {
    pub slot: Slot,
    /// The type at each position of the callback's parameters, 0 the first
    /// value it receives; `()` for a position the callee passes no known
    /// type at.
    pub passes: Vec<Option<InferredType>>,
    /// The contract holds only for a call that writes this literal at this
    /// place (`hook(before_dispatch => …)`).
    #[serde(default)]
    pub when: Option<SlotLiteral>,
    /// When the callee runs a callable written in the slot (`sub {…}`, a
    /// block a `&` prototype takes): later, by default, or during the call.
    #[serde(default)]
    pub runs: Runs,
    /// Whether a death inside a callable that runs during the call ends
    /// there and the call goes on (`lives`, `try_ok`), rather than
    /// unwinding through the call.
    #[serde(default)]
    pub catches: bool,
}

/// How many times a callee runs the callable it is handed, and when.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Runs {
    /// Stored or handed on: it runs at some later call, any number of times.
    #[default]
    Later,
    /// Exactly once, before the call returns (`lives { … }`).
    Once,
    /// At most once, before the call returns.
    Maybe,
    /// Any number of times, before the call returns (`first { … } @list`).
    Many,
}

/// A literal a call writes at a place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotLiteral {
    pub place: SlotPlace,
    pub is: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputKey {
    pub name: String,
    #[serde(default)]
    pub doc: Option<String>,
}

/// What an override or a manifest entry names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OverrideTarget {
    /// Method `name` defined on the package `class`. Match is by exact
    /// package name on the symbol — does NOT walk the inheritance chain
    /// (override the home class, not its callers).
    Method { class: String, name: String },
    /// Free-standing sub `name` in `package`. `package: None` matches
    /// top-level/script subs (symbols without an enclosing package).
    Sub {
        #[serde(default)]
        package: Option<String>,
        name: String,
    },
}

pub trait FrameworkPlugin: Send + Sync {
    fn id(&self) -> &str;
    fn triggers(&self) -> &[Trigger];

    /// Static type-override manifest. Read once at plugin load and
    /// applied at the end of every build — see `TypeOverride`. Default
    /// is no overrides; only plugins that need them implement this.
    fn overrides(&self) -> &[TypeOverride] {
        &[]
    }

    /// Static dispatch-verb manifest. Read once at plugin load and applied
    /// in the enrichment pass (cross-file receiver isa resolution) — see
    /// `DispatchVerb`. Default empty; only dispatch-style plugins declare.
    fn dispatch_verbs(&self) -> &[DispatchVerb] {
        &[]
    }

    /// Static attribute-macro manifest — declarator-position macros and what
    /// they signal (see `AttributeMacro`). Read once at plugin load, unioned,
    /// and applied to recovered classes in the pack analyze path. Default
    /// empty; only the C++ attributes plugin declares.
    #[cfg_attr(not(feature = "cpp"), allow(dead_code))]
    fn attribute_macros(&self) -> &[AttributeMacro] {
        &[]
    }

    /// Module-loading verbs — see `LoadVerb`. Default empty.
    fn load_verbs(&self) -> &[LoadVerb] {
        &[]
    }

    /// Static role-contract parameter-type manifest — see `ParamType`.
    /// Applied at the sub-declaration walk. Default empty.
    fn param_types(&self) -> &[ParamType] {
        &[]
    }

    /// Names this plugin treats as type-constraint constructors
    /// (`InstanceOf`, `ConsumerOf`, …). A cheap dispatch gate: the builder
    /// only folds a call into a `TypeConstraintOf` when its name is in the
    /// union of these across plugins. (First cut — a global gate; later
    /// this moves to the import seam so it's package-scoped.)
    fn type_constraint_names(&self) -> &[String] {
        &[]
    }

    /// Receiver classes that compose the fictional app surface
    /// (`file_analysis::APP_SURFACE_CLASS`) — the "open consumption" axis
    /// of the helper/plugin model (see `docs/adr/plugin-system.md`). Each
    /// listed class gains the surface as a synthetic ancestor in the MRO
    /// walk, so entities a plugin bridges to the surface resolve from
    /// every consumer (`$app->h`, `$c->h`, app subclasses) through the
    /// existing ancestor + bridge resolution — one bridge target, an open
    /// consumer set declared once. Default empty.
    fn app_surface_consumers(&self) -> &[String] {
        &[]
    }

    /// Methods a framework grants every class of its family — DBIC's
    /// `DBIx::Class::Core` surface, Moose's `meta`/`does`. They resolve
    /// through runtime machinery no static walk sees, so the
    /// unresolved-method diagnostic must stay silent on them. Core owns only
    /// the true `UNIVERSAL::` surface; a per-framework name list in a
    /// consumer is the rule-#10 shape this replaces. Default empty.
    fn meta_methods(&self) -> &[String] {
        &[]
    }

    /// Modules whose `use` turns the consuming package into a ROLE
    /// (the plugin-declared extension of core's base set: Moo::Role /
    /// Moose::Role / Mouse::Role / Role::Tiny). For role engines that
    /// aren't Moo-shaped — where emitting `SyntheticUse "Moo::Role"`
    /// would be a lie about the keyword surface — a plugin declares the
    /// engine module here and consumers are marked roles directly.
    /// Default empty.
    fn role_makers(&self) -> &[String] {
        &[]
    }

    /// Modules whose `use` gives the consuming package Moo-family `has`
    /// semantics — see [`FrameworkModeMaker`]. The bundled set lives in
    /// `frameworks/moo.rhai`; any plugin can declare another re-exporter.
    /// Default empty.
    fn framework_mode_makers(&self) -> &[FrameworkModeMaker] {
        &[]
    }

    /// Library functions whose result names what a reference is — see
    /// [`RefTagFunction`]. Default empty.
    fn ref_tag_functions(&self) -> &[RefTagFunction] {
        &[]
    }

    /// Prototypes of subs a module generates at import — see
    /// [`ModulePrototypes`]. Default empty.
    fn prototypes(&self) -> &[ModulePrototypes] {
        &[]
    }

    /// Spellings of a type library's check functions — see
    /// [`TypeCheckFunction`]. Default empty.
    fn type_check_functions(&self) -> &[TypeCheckFunction] {
        &[]
    }

    /// Type libraries whose constraints this plugin's vocabulary folds
    /// (`type_constraint_inner`) without reading their source — the ones
    /// that build their types at runtime where no declaration can be read.
    /// Default empty.
    fn constraint_libraries(&self) -> &[String] {
        &[]
    }

    /// Methods of a type-constraint value that check their argument — see
    /// [`TypeCheckMethod`]. Default empty.
    fn type_check_methods(&self) -> &[TypeCheckMethod] {
        &[]
    }

    /// The arguments whose hash is keyed by the receiver's COLUMN names
    /// (DBIC `search(\%cond, …)` / `create(\%cols)` etc.). Core links those
    /// keys to the class's columns for rename/references, on a receiver that
    /// is the slot's class or a subclass; another argument's hash (the
    /// trailing `\%attrs`) is not column-keyed. Default empty.
    fn column_keyed_verbs(&self) -> &[Slot] {
        &[]
    }

    /// The keys a framework method reads from the hash passed at a place,
    /// with their docs — installed in the file that declares the method.
    /// Default empty.
    fn input_keys(&self) -> &[InputKeys] {
        &[]
    }

    /// What a callable passes to a callback it is handed. Default empty.
    fn callback_contracts(&self) -> &[CallbackContract] {
        &[]
    }

    /// A topic-scoped route DSL this plugin owns (the
    /// Mojolicious::Lite shape): file-level route verbs whose implicit
    /// base a [`EmitAction::SetRouteBase`] emission sets and a scope
    /// function brackets. Core provides only the generic stack — every
    /// NAME in the mechanism (the gating module, the verb set, the
    /// scope function) is declared here, never hardcoded in core.
    fn topic_route_dsl(&self) -> Option<TopicRouteDsl> {
        None
    }

    /// Fold a constraint constructor's extracted params into the
    /// *constrained inner* type (the type a satisfying value has). The
    /// builder wraps the result in `TypeConstraintOf`. Return `None` to
    /// decline (`name` not ours, or unfoldable params). Arity lives here,
    /// not in the core — see `ConstraintParam`.
    #[allow(unused_variables)]
    /// Fold a constraint constructor to the constraint VALUE it produces —
    /// `TypeConstraintOf(inner)`, or `TypeConstraintOf(None)` for a name this
    /// plugin owns whose inner is not expressible. `None` means only "not my
    /// vocabulary", which is what lets a caller treat the name as something
    /// else (Moose reads an unknown type string as a class name).
    ///
    /// The registry asks every plugin and takes the first answer, so the fold
    /// itself is the gate: a plugin that does not recognise the name declines.
    fn type_constraint_inner(
        &self,
        name: &str,
        params: &[ConstraintParam],
    ) -> Option<InferredType> {
        None
    }

    /// Query-declared capture patterns — see `PatternSpec` and
    /// `docs/adr/plugin-system.md`. Read once at plugin load;
    /// compiled once per process. Default empty.
    fn patterns(&self) -> &[PatternSpec] {
        &[]
    }

    /// Called once per (pattern, match) after the live walk (or after
    /// the fold, for `phase: "fold"` patterns), with the projections
    /// that pattern declared. Pure function, returns emissions.
    #[allow(unused_variables)]
    fn on_match(&self, pattern: &str, m: &MatchContext) -> Vec<EmitAction> {
        Vec::new()
    }

    // ---- Use hook (parse time) ----
    //
    // Plugin observes a `use` statement and returns facts to push into
    // the symbol/ref/namespace tables. Declarative. Walk-interleaved so
    // kit expansion (`SyntheticUse`) precedes framework-gated native
    // behavior; other call/declaration shapes go through `patterns()`.

    #[allow(unused_variables)]
    fn on_use(&self, ctx: &UseContext) -> Vec<EmitAction> {
        Vec::new()
    }

    // ---- Query hooks (cursor time) ----
    //
    // Plugin inspects the cursor context and answers "do I have
    // something for this spot?". Imperative. Core asks every
    // applicable plugin after the native pipeline runs.

    /// Offer a signature at the cursor or claim the slot silently.
    /// Called BEFORE native sig help so the plugin can both provide
    /// its own shape AND suppress native when the plugin knows the
    /// cursor sits at a position native would mishandle.
    ///   * `None`               — plugin doesn't claim this cursor
    ///   * `Some(Show(sig))`    — show this signature
    ///   * `Some(Silent)`       — suppress native; show nothing
    #[allow(unused_variables)]
    fn on_signature_help(&self, ctx: &SigHelpQueryContext) -> Option<PluginSigHelpAnswer> {
        None
    }

    /// Contribute completion items and optionally assert authority
    /// over this cursor. Plugins return a `PluginCompletionAnswer`
    /// with a list of candidates and a flag saying whether to
    /// suppress the core's other completion sources at this spot
    /// (used when the plugin knows the cursor's a name slot for its
    /// dispatch, not a general method slot).
    #[allow(unused_variables)]
    fn on_completion(&self, ctx: &CompletionQueryContext) -> Option<PluginCompletionAnswer> {
        None
    }

}

// ---- Query-hook types ----

/// What the core tells a plugin when asking `on_signature_help`.
/// `on_completion` uses the same shape with `PluginCompletionAnswer`
/// for the return value.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SigHelpQueryContext {
    /// Innermost enclosing call at the cursor, if any.
    pub call: Option<CallFrame>,
    /// Nested container (array/hash literal) the cursor sits inside,
    /// when the cursor is past the top-level call args — e.g. cursor
    /// inside `[...]` at call-arg-1 of an enqueue dispatch. Lets a
    /// plugin recognize "the cursor is inside my handler-args slot
    /// wrapped in an arrayref" without the core knowing anything
    /// about arrayref-wrapped dispatch.
    pub cursor_inside: Option<ContainerFrame>,
    /// `ctx.current_package` at the cursor — helps plugins pick the
    /// right app/instance namespace when more than one exists.
    pub current_package: Option<String>,
    /// When the cursor sits inside the args of `use M ...`, the
    /// module name `M`. Plugins use this to claim use-line option
    /// completion (`use DDP { caller_info => 1 }`) without the core
    /// hard-coding any specific module's option list. Pairs with
    /// `cursor_inside` — a `Hash`-kind container plus this field
    /// gives a plugin everything it needs to return option keys.
    /// `None` when the cursor isn't inside a use statement's args.
    #[serde(default)]
    pub current_use_module: Option<String>,
}

pub type CompletionQueryContext = SigHelpQueryContext;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallFrame {
    pub is_method: bool,
    pub name: String,
    pub receiver_text: Option<String>,
    pub receiver_type: Option<InferredType>,
    pub args: Vec<ArgInfo>,
    /// Zero-indexed top-level arg slot the cursor is at (commas at
    /// the call's own arg list, not nested containers).
    pub cursor_arg_index: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContainerFrame {
    pub kind: ContainerKind,
    /// The cursor's slot within THIS container (comma count INSIDE
    /// the container before the cursor — `[a, b, ^]` = slot 2).
    pub active_slot: usize,
    /// For Hash containers: keys already written before the cursor.
    /// Empty for Array.
    pub existing_keys: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContainerKind {
    Array,
    Hash,
}

/// A minimal signature-help payload that plugins can construct
/// ergonomically. The core converts to full LSP `SignatureHelp`
/// (filling in active_signature etc.).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginSignatureHelp {
    pub label: String,
    pub params: Vec<String>,
    pub active_param: usize,
}

/// Plugin's answer to an `on_signature_help` query. Either show a
/// sig or silently claim the slot (suppresses native sig help).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PluginSigHelpAnswer {
    /// Plugin-rendered signature — used when the shape is entirely
    /// synthetic (the task wrapper form, say) and no existing Handler
    /// backs it.
    Show(PluginSignatureHelp),
    /// Claim the slot silently — suppresses native sig help without
    /// contributing anything. Used when the cursor sits in a position
    /// where the native path would mis-fire (e.g. the options hash of
    /// `enqueue` — native would show the task's sig instead of enqueue's
    /// own options).
    Silent,
    /// Delegate to the core: "render the sig for this Handler". The
    /// plugin has already resolved which Handler the cursor points at
    /// and which param slot is active; the core does the param lookup
    /// (including cross-file via `for_each_dispatch_handler_on_class`) and invocant
    /// stripping. Same delegation pattern as completion's
    /// `dispatch_targets_for`.
    ShowHandler {
        owner_class: String,
        dispatcher: String,
        handler_name: String,
        /// Active-param index in the DISPLAYED signature (post invocant
        /// strip). The core maps it through `saturating_sub(1)` if it
        /// needs the raw Handler-params index.
        active_param: usize,
    },
    /// Cursor is inside a call the plugin recognizes, but not in the
    /// slot it claims (e.g. outside Minion `enqueue`'s arrayref, which
    /// is where the task's args actually live). Core skips the
    /// string-dispatch fallback — which would otherwise show the
    /// task's sig indexed by the OUTER call's comma count, picking a
    /// random task param — and falls through to the method's OWN sig.
    ShowCallSig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginCompletionAnswer {
    pub items: Vec<PluginCompletion>,
    /// When true, core suppresses ALL native completion sources at
    /// this cursor — the plugin has claimed the slot. Use sparingly:
    /// only when the plugin knows the cursor's a dedicated dispatch
    /// name slot (e.g. enqueue arg-0) where method-of-receiver is
    /// nonsensical.
    #[serde(default)]
    pub exclusive: bool,
    /// Optional request to the core: "also populate with every
    /// handler name registered on this owner class via any of these
    /// dispatcher methods". Avoids forcing every plugin to re-walk
    /// the symbol table for a dispatcher-name completion slot. Core
    /// materializes Handler symbols whose owner matches and whose
    /// dispatchers list includes any of the named methods.
    #[serde(default)]
    pub dispatch_targets_for: Option<DispatchTargetRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DispatchTargetRequest {
    pub owner_class: String,
    pub dispatcher_names: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginCompletion {
    pub label: String,
    /// Plugin-chosen LSP-adjacent kind. Core maps to CompletionItemKind.
    pub kind: CompletionKindHint,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub insert_text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompletionKindHint {
    Function,
    Method,
    Field,
    Property,
    Value,
    Event,
    Operator,
    Keyword,
    Task,
    Helper,
    Route,
}

// ---- Registry ----

#[derive(Default)]
pub struct PluginRegistry {
    plugins: Vec<Box<dyn FrameworkPlugin>>,
    /// The registry's combined walk-phase query: the compiled query plus each
    /// spec's start pattern index. A property of THIS plugin set, so it is
    /// derived once per registry rather than per file.
    ///
    /// Filled on a BACKGROUND thread. Compiling it costs ~410 ms — comparable
    /// to compiling all the individual specs, because the work is roughly
    /// linear in total pattern source — and paying that synchronously puts it
    /// on the critical path of the first build in the process: a one-shot CLI
    /// verb on a small project went 686 ms to 1,101 ms, and under Rayon the
    /// first file to arrive stalls the whole pool behind it. Since the
    /// per-spec traversal is an always-correct fallback (and proven
    /// equivalent), "not compiled yet" is simply another reason to take it.
    combined_walk: std::sync::Arc<
        std::sync::OnceLock<Option<crate::build::builder::pattern_dispatch::CombinedParts>>,
    >,
    /// Whether the background compile has been kicked off. Separate from the
    /// `OnceLock` because the lock is only *set* when the compile finishes.
    combined_walk_started: std::sync::atomic::AtomicBool,
    /// Resolved type-check calls by library, then name. Reset by `register`,
    /// the registry's only mutation.
    type_checks: std::sync::RwLock<std::collections::HashMap<String, std::collections::HashMap<String, Option<TypeCheck>>>>,
    /// Plugins found on disk that did not load, one line each (path and
    /// reason). Kept with the registry so the server can show them: a
    /// refused plugin otherwise only reaches the log.
    refused: Vec<String>,
    /// The registered overrides' demand arms, as core reads them.
    demand_arms: Vec<DemandArm>,
}

impl std::fmt::Debug for PluginRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginRegistry")
            .field("count", &self.plugins.len())
            .field("ids", &self.plugins.iter().map(|p| p.id()).collect::<Vec<_>>())
            .finish()
    }
}

/// Compile the combined query on the calling thread instead of a background
/// one: under `cargo test`, so the combined path is actually exercised rather
/// than racing a thread that never wins on a one-file build.
fn combined_walk_is_synchronous() -> bool {
    cfg!(test)
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a plugin that failed to load (compile error, bad manifest,
    /// API version mismatch).
    pub fn refuse(&mut self, why: String) {
        self.refused.push(why);
    }

    /// The plugins that failed to load, in load order.
    pub fn refused(&self) -> &[String] {
        &self.refused
    }

    pub fn register(&mut self, plugin: Box<dyn FrameworkPlugin>) {
        self.demand_arms.extend(plugin.overrides().iter().flat_map(|o| DemandArm::lowered(plugin.id(), o)));
        self.plugins.push(plugin);
        self.type_checks = Default::default();
    }

    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// Every registered plugin, unfiltered. Used for hooks that
    /// can't rely on the trigger filter — `on_use` in particular,
    /// because the `UsesModule(X)` trigger is false UNTIL `use X`
    /// has been processed, so filtering would prevent the plugin
    /// from ever hooking the statement that introduces the trigger.
    /// Plugins that use `on_use` should filter on `ctx.module_name`.
    /// The combined walk-phase query if it is ready, kicking off the
    /// background compile the first time it is asked for.
    ///
    /// `None` means "take the per-spec path" — either the compile is still
    /// running or it produced no usable query. The caller cannot tell the two
    /// apart, and must not: both mean the same thing to it.
    ///
    /// `derive` runs on the spawned thread, so it takes no borrow of the
    /// registry; the builder side closes over owned spec sources.
    pub(crate) fn combined_walk(
        &self,
        derive: impl FnOnce() -> Option<crate::build::builder::pattern_dispatch::CombinedParts> + Send + 'static,
    ) -> Option<&crate::build::builder::pattern_dispatch::CombinedParts> {
        use std::sync::atomic::Ordering;
        if let Some(v) = self.combined_walk.get() {
            return v.as_ref();
        }
        if combined_walk_is_synchronous() {
            // `get_or_init`, not `set`: under Rayon several threads arrive
            // together, and `set` would have each of them compile the query
            // only for one to win the slot. Blocking the losers is the point
            // of the synchronous mode anyway.
            return self
                .combined_walk
                .get_or_init(derive)
                .as_ref();
        }
        if !self.combined_walk_started.swap(true, Ordering::Relaxed) {
            let slot = std::sync::Arc::clone(&self.combined_walk);
            // Detached: nothing waits on it, and a registry outliving the
            // process is the only way the thread outlives the slot.
            let spawned = std::thread::Builder::new()
                .name("pd-combine".into())
                .spawn(move || {
                    let _ = slot.set(derive());
                })
                .is_ok();
            if !spawned {
                // Releasing the flag matters: the slot is only ever filled by
                // the thread, so a swallowed spawn failure would leave every
                // later call taking the per-spec path forever — correct, but
                // silently and permanently slower. Let the next caller retry.
                self.combined_walk_started.store(false, Ordering::Relaxed);
                crate::util::ghost_stats::count("pd.combine.spawn_failed");
            }
        }
        None
    }

    pub fn all(&self) -> impl Iterator<Item = &dyn FrameworkPlugin> {
        self.plugins.iter().map(|p| p.as_ref())
    }

    /// Yield every (plugin_id, override) pair across the registry.
    /// Trigger-independent: the builder applies overrides whenever a
    /// local symbol matches their target, regardless of which packages
    /// the file uses. Cheap to call — overrides are static `&[..]`
    /// borrows from each plugin.
    pub fn overrides<'a>(&'a self) -> impl Iterator<Item = (&'a str, &'a TypeOverride)> + 'a {
        self.plugins
            .iter()
            .flat_map(|p| p.overrides().iter().map(move |o| (p.id(), o)))
    }

    /// Yield every dispatch-verb declaration across the registry.
    /// Trigger-independent, same rationale as `overrides`.
    pub fn dispatch_verbs<'a>(&'a self) -> impl Iterator<Item = &'a DispatchVerb> + 'a {
        self.plugins.iter().flat_map(|p| p.dispatch_verbs().iter())
    }

    /// Yield every attribute-macro declaration across the registry.
    /// Trigger-independent, same rationale as `dispatch_verbs`.
    #[cfg_attr(not(feature = "cpp"), allow(dead_code))]
    pub fn attribute_macros<'a>(&'a self) -> impl Iterator<Item = &'a AttributeMacro> + 'a {
        self.plugins.iter().flat_map(|p| p.attribute_macros().iter())
    }

    /// Collapse the attribute-macro union into a `macro name → signal` map —
    /// the lookup the pack analyze path performs per recovered class. A later
    /// plugin's entry for the same name wins (registration order).
    #[cfg_attr(not(feature = "cpp"), allow(dead_code))]
    pub fn attribute_macro_signals(&self) -> std::collections::HashMap<String, String> {
        self.attribute_macros()
            .map(|m| (m.name.clone(), m.signal.clone()))
            .collect()
    }

    pub fn load_verbs<'a>(&'a self) -> impl Iterator<Item = &'a LoadVerb> + 'a {
        self.plugins.iter().flat_map(|p| p.load_verbs().iter())
    }

    /// Yield every role-contract parameter-type rule across the registry.
    pub fn param_types<'a>(&'a self) -> impl Iterator<Item = &'a ParamType> + 'a {
        self.plugins.iter().flat_map(|p| p.param_types().iter())
    }

    /// Union of constraint-constructor names across the registry — the
    /// builder's dispatch gate for which calls to fold into a constraint.
    pub fn type_constraint_names<'a>(&'a self) -> impl Iterator<Item = &'a str> + 'a {
        self.plugins
            .iter()
            .flat_map(|p| p.type_constraint_names().iter().map(|s| s.as_str()))
    }

    /// Union of app-surface consumer classes across the registry — the
    /// declared receiver set that composes the app surface (one place,
    /// open). The builder bakes this onto `FileAnalysis` so the
    /// query-time ancestor walk can inject the synthetic-parent edge.
    pub fn app_surface_consumers<'a>(&'a self) -> impl Iterator<Item = &'a str> + 'a {
        self.plugins
            .iter()
            .flat_map(|p| p.app_surface_consumers().iter().map(|s| s.as_str()))
    }

    pub fn meta_methods<'a>(&'a self) -> impl Iterator<Item = &'a str> + 'a {
        self.plugins
            .iter()
            .flat_map(|p| p.meta_methods().iter().map(|s| s.as_str()))
    }

    /// Union of role-maker modules across the registry — the open
    /// extension of the builder's base role-engine set.
    pub fn role_makers<'a>(&'a self) -> impl Iterator<Item = &'a str> + 'a {
        self.plugins
            .iter()
            .flat_map(|p| p.role_makers().iter().map(|s| s.as_str()))
    }

    /// Union of framework-mode makers across the registry — the open set of
    /// modules whose `use` grants Moo-family `has` semantics. The builder
    /// bakes this into its module → (mode, keywords) lookup at start.
    pub fn framework_mode_makers<'a>(
        &'a self,
    ) -> impl Iterator<Item = &'a FrameworkModeMaker> + 'a {
        self.plugins
            .iter()
            .flat_map(|p| p.framework_mode_makers().iter())
    }

    /// Every module's generated-sub prototypes across the registry.
    pub fn prototypes<'a>(&'a self) -> impl Iterator<Item = &'a ModulePrototypes> + 'a {
        self.plugins.iter().flat_map(|p| p.prototypes().iter())
    }

    /// Union of ref-tag functions across the registry.
    pub fn ref_tag_functions<'a>(&'a self) -> impl Iterator<Item = &'a RefTagFunction> + 'a {
        self.plugins.iter().flat_map(|p| p.ref_tag_functions().iter())
    }

    /// The type-check method named `name`, if any plugin declares one.
    pub fn type_check_method(&self, name: &str) -> Option<&TypeCheckMethod> {
        self.plugins.iter().flat_map(|p| p.type_check_methods().iter()).find(|m| m.name == name)
    }

    /// The check a call to `name` from `library` makes, if its name is a
    /// check function's spelling. A library a plugin's vocabulary speaks
    /// for folds the constraint the way `isa => Int` does — and one it owns
    /// with no inner (`is_Object`) proves nothing; any other library's
    /// constraint is the one that library declares. The spelling is all a
    /// consumer's build can see, so a non-type library's `is_hashref` is a
    /// check too: asked, its library declares no `hashref` constraint and it
    /// proves nothing.
    pub fn type_check(&self, library: &str, name: &str) -> Option<TypeCheck> {
        if let Some(hit) = self.type_checks.read().unwrap().get(library).and_then(|by_name| by_name.get(name)) {
            return hit.clone();
        }
        let check = self.resolve_type_check(library, name);
        self.type_checks
            .write()
            .unwrap()
            .entry(library.to_string())
            .or_default()
            .insert(name.to_string(), check.clone());
        check
    }

    fn resolve_type_check(&self, library: &str, name: &str) -> Option<TypeCheck> {
        let (constraint, asserts) = self
            .plugins
            .iter()
            .flat_map(|p| p.type_check_functions().iter())
            .find_map(|f| Some((name.strip_prefix(f.prefix.as_str()).filter(|c| !c.is_empty())?, f.asserts)))?;
        let owned = self.plugins.iter().any(|p| p.constraint_libraries().iter().any(|l| l == library));
        let constraint = match owned.then(|| self.type_constraint_inner(constraint, &[])).flatten() {
            Some(folded) => CheckedConstraint::Proves(folded.constrained_inner()?.clone()),
            None => CheckedConstraint::Declared { library: library.to_string(), name: constraint.to_string() },
        };
        Some(TypeCheck { constraint, asserts })
    }

    /// Every plugin's input keys.
    pub fn input_keys<'a>(&'a self) -> impl Iterator<Item = &'a InputKeys> + 'a {
        self.plugins.iter().flat_map(|p| p.input_keys().iter())
    }

    /// Every plugin's callback contracts, each with the plugin stating it.
    pub fn callback_contracts<'a>(&'a self) -> impl Iterator<Item = (&'a str, &'a CallbackContract)> + 'a {
        self.plugins.iter().flat_map(|p| p.callback_contracts().iter().map(move |c| (p.id(), c)))
    }

    /// The column-keyed arguments across the registry, one entry per class
    /// and place, as a build bakes them.
    pub fn column_keyed_verbs(&self) -> Vec<crate::model::file_analysis::ColumnKeyedVerbs> {
        let mut out: Vec<crate::model::file_analysis::ColumnKeyedVerbs> = Vec::new();
        for slot in self.plugins.iter().flat_map(|p| p.column_keyed_verbs()) {
            let Some((class, verb)) = slot.method() else { continue };
            match out.iter_mut().find(|v| v.class == class && v.place == slot.place) {
                Some(v) => v.verbs.push(verb.to_string()),
                None => out.push(crate::model::file_analysis::ColumnKeyedVerbs {
                    class: class.to_string(),
                    place: slot.place,
                    verbs: vec![verb.to_string()],
                }),
            }
        }
        out
    }

    /// Every demand arm across the registry, lowered when its plugin
    /// registered. Trigger-independent, like `overrides`.
    pub fn demand_arms(&self) -> &[DemandArm] {
        &self.demand_arms
    }

    /// Fold a constraint constructor → its inner type, asking the plugin(s)
    /// that claim `name`. First non-`None` wins.
    pub fn type_constraint_inner(
        &self,
        name: &str,
        params: &[ConstraintParam],
    ) -> Option<InferredType> {
        self.plugins.iter().find_map(|p| p.type_constraint_inner(name, params))
    }

    /// Return plugins whose triggers match the current package context.
    pub fn applicable<'a>(
        &'a self,
        query: &TriggerQuery<'_>,
    ) -> impl Iterator<Item = &'a dyn FrameworkPlugin> + 'a {
        let uses = query.package_uses.to_vec();
        let parents = query.package_parents.to_vec();
        self.plugins.iter().filter_map(move |p| {
            let q = TriggerQuery {
                package_uses: &uses,
                package_parents: &parents,
            };
            if trigger_fires(p.triggers(), &q) {
                Some(p.as_ref())
            } else {
                None
            }
        })
    }
}

/// Does any of `triggers` fire for the given package context? The one
/// trigger-matching implementation — `applicable()` and the pattern
/// dispatch's per-match-site gating both route through it.
pub fn trigger_fires(triggers: &[Trigger], q: &TriggerQuery<'_>) -> bool {
    triggers.iter().any(|t| match t {
        Trigger::Always => true,
        Trigger::UsesModule(m) => q.package_uses.iter().any(|u| u == m),
        Trigger::ClassIsa(_) | Trigger::ClassUnder(_) => {
            t.ancestor_test().is_some_and(|test| q.package_parents.iter().any(|parent| test.holds(parent)))
        }
    })
}

/// Thin view over per-package state used for trigger matching.
pub struct TriggerQuery<'a> {
    pub package_uses: &'a [String],
    pub package_parents: &'a [String],
}

#[cfg(test)]
mod tests {
    /// The registry's warm waits on the shared pool, and a pool job asks
    /// the same cell for the registry (a resolver analysis stolen by a
    /// worker waiting in that warm). On a one-thread pool the job can only
    /// finish if the cell is free while the warm waits; holding the lock
    /// across the warm deadlocks every time.
    #[test]
    fn a_warm_on_the_pool_never_holds_the_cell() {
        use std::sync::mpsc;
        static CELL: super::KeyedCell<u32, u32> = super::KeyedCell::new();
        let pool = std::sync::Arc::new(rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let value = CELL.get_or_build(1, || 7, |_| {
                let (job_tx, job_rx) = mpsc::channel();
                pool.spawn(move || {
                    let _ = job_tx.send(*CELL.get_or_build(1, || 0, |_| {}));
                });
                pool.install(|| ());
                assert_eq!(job_rx.recv().ok(), Some(7), "the pool job reads the installed value");
            });
            let _ = tx.send(*value);
        });
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(30)),
            Ok(7),
            "the cell's lock was held across pool work"
        );
    }

    use super::*;
    use tree_sitter::Point;

    fn span(r1: usize, c1: usize, r2: usize, c2: usize) -> Span {
        Span {
            start: Point::new(r1, c1),
            end: Point::new(r2, c2),
        }
    }

    struct StubPlugin {
        id: &'static str,
        triggers: Vec<Trigger>,
        sig_answer: Option<PluginSigHelpAnswer>,
        completion_answer: Option<PluginCompletionAnswer>,
    }

    impl FrameworkPlugin for StubPlugin {
        fn id(&self) -> &str { self.id }
        fn triggers(&self) -> &[Trigger] { &self.triggers }
        fn on_signature_help(&self, _ctx: &SigHelpQueryContext) -> Option<PluginSigHelpAnswer> {
            self.sig_answer.clone()
        }
        fn on_completion(&self, _ctx: &CompletionQueryContext) -> Option<PluginCompletionAnswer> {
            self.completion_answer.clone()
        }
    }

    fn stub(id: &'static str) -> StubPlugin {
        StubPlugin { id, triggers: vec![Trigger::Always], sig_answer: None, completion_answer: None }
    }

    fn empty_qctx() -> SigHelpQueryContext {
        SigHelpQueryContext {
            call: None,
            cursor_inside: None,
            current_package: None,
            current_use_module: None,
        }
    }

    #[test]
    fn trigger_uses_module_matches_only_when_used() {
        let mut reg = PluginRegistry::new();
        reg.register(Box::new(StubPlugin {
            id: "mojo-base",
            triggers: vec![Trigger::UsesModule("Mojo::Base".into())],
            sig_answer: None,
            completion_answer: None,
        }));

        let uses_mojo: Vec<String> = vec!["Mojo::Base".into()];
        let uses_none: Vec<String> = vec![];
        let parents: Vec<String> = vec![];

        let m = reg.applicable(&TriggerQuery {
            package_uses: &uses_mojo,
            package_parents: &parents,
        }).count();
        assert_eq!(m, 1);

        let m = reg.applicable(&TriggerQuery {
            package_uses: &uses_none,
            package_parents: &parents,
        }).count();
        assert_eq!(m, 0);
    }

    #[test]
    fn class_under_matches_a_namespace_and_class_isa_a_class() {
        let mut reg = PluginRegistry::new();
        reg.register(Box::new(StubPlugin {
            id: "dbic",
            triggers: vec![Trigger::ClassUnder("DBIx::Class".into())],
            sig_answer: None,
            completion_answer: None,
        }));

        let uses: Vec<String> = vec![];
        let parents = vec!["DBIx::Class::Core".to_string()];

        let m = reg.applicable(&TriggerQuery {
            package_uses: &uses,
            package_parents: &parents,
        }).count();
        assert_eq!(m, 1, "DBIx::Class::Core should match prefix DBIx::Class");

        assert!(!trigger_fires(
            &[Trigger::ClassIsa("DBIx::Class".into())],
            &TriggerQuery { package_uses: &uses, package_parents: &parents },
        ));

        let other = vec!["DBIx::Classy".to_string()];
        let m = reg.applicable(&TriggerQuery {
            package_uses: &uses,
            package_parents: &other,
        }).count();
        assert_eq!(m, 0);
    }

    #[test]
    fn emitted_param_converts_to_param_info() {
        let ep = EmittedParam {
            name: "$val".into(),
            default: None,
            is_slurpy: false,
            pass: ParamPass::Positional,
            is_invocant: false,
        };
        let pi: ParamInfo = ep.into();
        assert_eq!(pi.name, "$val");
    }

    #[test]
    fn emit_action_serializable() {
        let action = EmitAction::Method {
            name: "foo".into(),
            span: span(0, 0, 0, 3),
            selection_span: span(0, 0, 0, 3),
            params: vec![],
            is_method: true,
            return_type: None,
            doc: None,
            on_class: None,
            display: None,
            hide_in_outline: false,
            opaque_return: false,
            outline_label: None,
            verb: None,
            return_via_edge: None,
            returns_value: None,
            attr: None,
            callable: None,
            runs_method: None,
        };
        let json = serde_json::to_string(&action).unwrap();
        assert!(json.contains("\"Method\""));
        assert!(json.contains("\"foo\""));
    }

    // ---- IoC query hook semantics ----
    //
    // The tests below pin the contract that the symbols.rs wiring
    // relies on: iteration order is registration order, first
    // answer wins at a per-plugin level, and `Silent` / `exclusive`
    // are honored without bundled-plugin coupling.

    #[test]
    fn iteration_order_is_registration_order() {
        // If two plugins both claim a slot, the first-registered one
        // wins. symbols.rs uses `applicable()` which returns an iter
        // over `self.plugins` in registration order, so the "who
        // wins" question collapses to "who registered first".
        let mut reg = PluginRegistry::new();
        reg.register(Box::new(stub("first")));
        reg.register(Box::new(stub("second")));

        let uses: Vec<String> = vec![];
        let parents: Vec<String> = vec![];
        let ids: Vec<&str> = reg.applicable(&TriggerQuery {
            package_uses: &uses, package_parents: &parents,
        }).map(|p| p.id()).collect();
        assert_eq!(ids, vec!["first", "second"],
            "applicable() preserves registration order — symbols.rs relies on \
             this for deterministic first-match-wins behavior");
    }

    #[test]
    fn sig_help_silent_variant_is_distinct_from_show() {
        // The `Silent` variant must carry no payload; symbols.rs
        // branches on it directly. Round-tripping through serde
        // catches any future refactor that accidentally flattens it.
        let silent = PluginSigHelpAnswer::Silent;
        let json = serde_json::to_string(&silent).unwrap();
        let back: PluginSigHelpAnswer = serde_json::from_str(&json).unwrap();
        assert!(matches!(back, PluginSigHelpAnswer::Silent));

        // Show carries a signature — distinct JSON shape.
        let show = PluginSigHelpAnswer::Show(PluginSignatureHelp {
            label: "x".into(), params: vec![], active_param: 0,
        });
        let show_json = serde_json::to_string(&show).unwrap();
        assert!(show_json.contains("Show"));
        assert!(!show_json.contains("\"Silent\""));
    }

    #[test]
    fn completion_exclusive_and_dispatch_targets_coexist() {
        // `exclusive` and `dispatch_targets_for` are orthogonal: a
        // plugin can claim the slot AND delegate handler-name
        // population to the core in the same answer. symbols.rs
        // returns early on `exclusive` but still walks
        // `dispatch_targets_for` first.
        let ans = PluginCompletionAnswer {
            items: vec![],
            exclusive: true,
            dispatch_targets_for: Some(DispatchTargetRequest {
                owner_class: "Minion".into(),
                dispatcher_names: vec!["enqueue".into()],
            }),
        };
        assert!(ans.exclusive);
        assert!(ans.dispatch_targets_for.is_some());
        // Round-trip — both fields must survive.
        let json = serde_json::to_string(&ans).unwrap();
        let back: PluginCompletionAnswer = serde_json::from_str(&json).unwrap();
        assert!(back.exclusive);
        assert_eq!(
            back.dispatch_targets_for.unwrap().owner_class,
            "Minion"
        );
    }

    #[test]
    fn first_answering_plugin_claims_sig_help() {
        // Mirror of how symbols.rs iterates: break on first Some.
        // Second plugin never runs. This documents the contract so a
        // future refactor that wants "all plugins contribute" has to
        // explicitly change this test.
        let mut reg = PluginRegistry::new();
        reg.register(Box::new(StubPlugin {
            id: "winner",
            triggers: vec![Trigger::Always],
            sig_answer: Some(PluginSigHelpAnswer::Silent),
            completion_answer: None,
        }));
        reg.register(Box::new(StubPlugin {
            id: "loser",
            triggers: vec![Trigger::Always],
            sig_answer: Some(PluginSigHelpAnswer::Show(PluginSignatureHelp {
                label: "never-seen".into(), params: vec![], active_param: 0,
            })),
            completion_answer: None,
        }));

        let uses: Vec<String> = vec![];
        let parents: Vec<String> = vec![];
        let qctx = empty_qctx();
        let mut answers = Vec::new();
        for p in reg.applicable(&TriggerQuery {
            package_uses: &uses, package_parents: &parents,
        }) {
            if let Some(a) = p.on_signature_help(&qctx) {
                answers.push((p.id().to_string(), a));
                break; // symbols.rs breaks on first Some — tested here
            }
        }
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].0, "winner");
        assert!(matches!(answers[0].1, PluginSigHelpAnswer::Silent));
    }
}
