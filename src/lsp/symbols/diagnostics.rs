//! Diagnostics: unresolved names, the narrowing family, `DiagnosticOptions`.

use crate::model::file_analysis::Acquire;
use super::*;

/// Every diagnostic code this adapter mints, spelled ONCE. Metrics key on
/// these strings (per-file yield counts in the ghost lane), so a literal at a
/// mint site is a typo away from a silently separate metric bucket — the
/// wide-table drift failure in string form.
pub mod codes {
    pub const UNRESOLVED_FUNCTION: &str = "unresolved-function";
    pub const UNRESOLVED_METHOD: &str = "unresolved-method";
    pub const UNDEF_DEREF: &str = "undef-deref";
    pub const OPTIONAL_DEREF: &str = "optional-deref";
    pub const DEREF_SHAPE_MISMATCH: &str = "deref-shape-mismatch";
    pub const DEREF_MAY_DIE: &str = "deref-may-die";
    pub const NEVER_RUNS: &str = "never-runs";
    pub const ROLE_REQUIRES_UNFULFILLED: &str = "role-requires-unfulfilled";
    pub const IMPORT_HIDES_METHOD: &str = "import-hides-method";
    pub const HELPER_NOT_LOADED: &str = "helper-not-loaded";
    pub const UNRESOLVED_DISPATCH: &str = "unresolved-dispatch";
    pub const UNKNOWN_HASH_KEY: &str = "unknown-hash-key";
    pub const MISSING_DECLARATION: &str = "missing-declaration";
    pub const SUB_DEFINED_AGAIN: &str = "sub-defined-again";
    pub const RESOLVED_BY_WIDENING: &str = "resolved-by-widening";
    pub const READONLY_WRITE: &str = "readonly-write";
    pub const LIST_IN_PAIRS: &str = "list-in-pairs";
    pub const UNCHECKED_INDEX: &str = "unchecked-index";
    pub const UNCHECKED_KEY: &str = "unchecked-key";
    pub const OVERRIDE_BREAKS_PARENT: &str = "override-breaks-parent";
}

/// `list-in-pairs`: a call among a call's key/value arguments that gives
/// other than one value, so a key the code passes lands as a value
/// (`FileAnalysis::misread_pairs`). Always on: the code reads one way and
/// runs another.
pub fn list_in_pairs_diagnostics(analysis: &FileAnalysis, module_index: &ModuleIndex) -> Vec<Diagnostic> {
    use crate::model::file_analysis::ListValues;
    analysis
        .misread_pairs(Some(module_index))
        .into_iter()
        .map(|m| {
            let gives = match m.values {
                ListValues::Exactly(1) => "one value".to_string(),
                ListValues::Exactly(n) => format!("{n} values"),
                ListValues::Even => "a hash's pairs".to_string(),
                ListValues::Any => "a list".to_string(),
            };
            Diagnostic {
                range: span_to_range(m.span),
                severity: Some(DiagnosticSeverity::WARNING),
                code: Some(NumberOrString::String(codes::LIST_IN_PAIRS.into())),
                source: Some("perl-lsp".into()),
                message: format!(
                    "misleading: this call gives {gives} here, not one, so `{}` and the pairs after it are misread",
                    m.key
                ),
                ..Default::default()
            }
        })
        .collect()
}

/// `resolved-by-widening`: a class or function reference whose identity
/// nothing indexed declares, answered by a same-leaf one of another
/// namespace (`FileAnalysis::widened_references`). Always on, because the
/// widened answer is a guess every verb now acts on; the lookup is the
/// file's own scope, so only a use-map language reaches it.
pub fn widening_diagnostics(analysis: &FileAnalysis, module_index: &ModuleIndex) -> Vec<Diagnostic> {
    use crate::build::language_driver::LanguageRegistry;
    use crate::model::file_analysis::{CrossFileLookup, PackVisibility};
    if LanguageRegistry::pack_visibility(&analysis.language) != PackVisibility::NameKeyed {
        return Vec::new();
    }
    let base: &dyn CrossFileLookup = module_index;
    let scoped = crate::index::resolve::origin_scope(base, analysis, None);
    analysis
        .widened_references(&scoped)
        .into_iter()
        .map(|w| Diagnostic {
            range: span_to_range(w.span),
            severity: Some(DiagnosticSeverity::INFORMATION),
            code: Some(NumberOrString::String(codes::RESOLVED_BY_WIDENING.into())),
            source: Some("perl-lsp".into()),
            message: format!(
                "nothing indexed declares `{}`; resolved by its leaf to `{}`",
                w.named, w.resolved
            ),
            ..Default::default()
        })
        .collect()
}

/// `readonly-write`: a member written where it may not be set
/// (`FileAnalysis::misplaced_member_writes`). Always on: from outside the
/// member's set scope, or again once set, it fails at runtime every time
/// (WARNING); a write-once member set by its class family outside a
/// constructor is bad form (HINT).
/// One code at two severities, so one switch silences the family. Resolves
/// through the file's own scope, as navigation does.
pub fn readonly_write_diagnostics(analysis: &FileAnalysis, module_index: &ModuleIndex) -> Vec<Diagnostic> {
    use crate::model::file_analysis::{CrossFileLookup, MisplacedWriteKind};
    let base: &dyn CrossFileLookup = module_index;
    let scoped = crate::index::resolve::origin_scope(base, analysis, None);
    analysis
        .misplaced_member_writes(Some(&scoped))
        .into_iter()
        .map(|w| {
            let classes = w.classes.join(" or ");
            let (severity, message) = match w.kind {
                MisplacedWriteKind::AlreadySet => (
                    DiagnosticSeverity::WARNING,
                    format!("readonly property `{}` of {classes} is already set here", w.member),
                ),
                MisplacedWriteKind::OutsideClass => (
                    DiagnosticSeverity::WARNING,
                    format!("`{}` of {classes} cannot be set from outside {classes}", w.member),
                ),
                MisplacedWriteKind::OutsideFamily => (
                    DiagnosticSeverity::WARNING,
                    format!("`{}` of {classes} cannot be set from outside {classes} or a subclass", w.member),
                ),
                MisplacedWriteKind::OutsideConstructor => (
                    DiagnosticSeverity::HINT,
                    format!("readonly property `{}` of {classes} is set outside the constructor", w.member),
                ),
            };
            Diagnostic {
                range: span_to_range(w.span),
                severity: Some(severity),
                code: Some(NumberOrString::String(codes::READONLY_WRITE.into())),
                source: Some("perl-lsp".into()),
                message,
                ..Default::default()
            }
        })
        .collect()
}

// ---- Diagnostics ----

/// Diagnostic toggles. Defaults are all-off: the opt-in QA/plugin-author
/// channels (noise for end users) and the opt-outs of the default-on
/// `missing-declaration` and `sub-defined-again`; the always-on hints (`unresolved-function` /
/// `unresolved-method`) ignore this.
///
/// **The struct is the schema.** `rename_all = "camelCase"` makes each field
/// its own LSP key under `initializationOptions.diagnostics`, so `backend.rs`
/// parses the whole block with one `serde_json::from_value` — no hand-mapped
/// key strings to drift. `default` fills any absent key with `false`. The CLI
/// surface (`DiagnosticOptions::from_cli_args`) is the one spelling serde
/// can't derive; `cli_flags_match_diagnostic_option_fields` guards it against
/// drift. A `Config` god-struct, a generated editor schema, and richer
/// per-code config are a design note in `docs/prompt-config-schema.md`. See
/// `docs/adr/receiver-gated-dispatch.md`, `docs/adr/narrowing-diagnostics.md`.
#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DiagnosticOptions {
    /// Fire `unresolved-dispatch` when a known dispatch verb's receiver can't
    /// be typed (`GateResult::ReceiverUntyped`) — never on a settled
    /// `DoesNotApply`. Off by default.
    pub unresolved_dispatch: bool,
    /// Fire `use-after-move` on the decidable subset (straight-line, in-function,
    /// local-only moved-then-used). Pack-language (C++) channel, off by default —
    /// it is a heuristic-adjacent lane whose honest subset is narrow. See
    /// `use_after_move_reads` / `docs/adr/use-after-move.md`.
    pub use_after_move: bool,
    /// Extend `unresolved-method` past locally-defined classes to any
    /// cross-file-resolvable class (D8). The local case is always-on; this
    /// opt-in lifts the `is_local_class` gate so a narrowed or otherwise
    /// cross-file-typed receiver (`$x->isa('Some::Dep'); $x->bogus`) is
    /// checked too, gated by the same complete-ancestry honest-silent valve.
    /// Off by default: cross-file classes carry more codegen/XS methods the
    /// static walker can't see (the diag-09/10 Log4perl-accessor class), so
    /// it earns trust before promotion. See docs/adr/narrowing-diagnostics.md.
    pub unresolved_method_cross_file: bool,
    /// Fire `optional-deref` (D2) when a receiver is `Optional<T>` at an
    /// unguarded use point (a possible undef deref — the strictNullChecks
    /// analog). Narrowing strips the `Optional` under a dominating
    /// `defined`/`blessed` guard, so a surviving `Optional` is unguarded by
    /// construction. "May be undef", not "is" — opt-in, INFORMATION severity,
    /// with a guard-insertion quick-fix. Off by default.
    pub optional_deref: bool,
    /// Fire `redundant-guard` (D3) / `contradictory-guard` (D4): a guard whose
    /// outcome is constant given the subject's prior type (`if (defined $x)`
    /// where `$x` is already a confident value; `$x->isa('Foo')` where `$x` is
    /// already `Foo` or an unrelated class). Off by default — needs confident
    /// prior types and MRO relatedness, so it earns trust before promotion.
    pub redundant_guard: bool,
    /// Fire `misspelled-class`: a class test (`$x->isa('Foo::Bar')`,
    /// `ref $x eq 'Foo::Bar'`) naming a class nothing declares where one
    /// with nearly that name is declared, so the test can only fail. Off by
    /// default: a class made at run time is not seen as declared.
    pub misspelled_class: bool,
    /// Fire the deref lane (D6) over what a deref makes of its receiver:
    /// `deref-shape-mismatch` where every arm dies on it (`$x->{k}` on an
    /// array ref or, under `strict refs`, a string), `deref-may-die` where
    /// some do, `never-runs` where no value reaches it. Objects never die
    /// on a deref; open receivers claim nothing. Off by default.
    pub deref_shape: bool,
    /// Turn OFF `missing-declaration` (an undeclared variable, what `use
    /// strict 'vars'` rejects), which is on by default. Spelled as an
    /// opt-out so every field keeps the all-off default.
    pub disable_missing_declaration: bool,
    /// Turn OFF `sub-defined-again` (a sub that never runs because the file
    /// defines its name again further down), which is on by default.
    pub disable_sub_defined_again: bool,
    /// Fire `unchecked-index`: an unguarded deref of a value read at an
    /// index the list may not reach (`Hopefully<T>` from a rest slot). Off
    /// by default; the type says `Hopefully` either way.
    pub unchecked_index: bool,
    /// Fire `unchecked-key`: an unguarded deref of a value read at a key
    /// the shape may lack (through a map's rest, or written on some paths
    /// only). Off by default.
    pub unchecked_key: bool,
    /// Fire `override-breaks-parent`: a class's method returns what the
    /// parent's own code cannot use (`docs/adr/child-contracts.md`). Off by
    /// default.
    pub override_breaks_parent: bool,
}

impl DiagnosticOptions {
    /// Parse the opt-in flags from CLI args (`--optional-deref`, …). The kebab
    /// flag for each field mirrors its serde camelCase key; the mapping is
    /// explicit here (serde doesn't parse argv) and pinned by
    /// `cli_flags_match_diagnostic_option_fields`.
    pub fn from_cli_args(args: &[String]) -> Self {
        let has = |flag: &str| args.iter().any(|a| a == flag);
        DiagnosticOptions {
            unresolved_dispatch: has("--unresolved-dispatch"),
            use_after_move: has("--use-after-move"),
            unresolved_method_cross_file: has("--unresolved-method-cross-file"),
            optional_deref: has("--optional-deref"),
            redundant_guard: has("--redundant-guard"),
            misspelled_class: has("--misspelled-class"),
            deref_shape: has("--deref-shape"),
            disable_missing_declaration: has("--disable-missing-declaration"),
            disable_sub_defined_again: has("--disable-sub-defined-again"),
            unchecked_index: has("--unchecked-index"),
            unchecked_key: has("--unchecked-key"),
            override_breaks_parent: has("--override-breaks-parent"),
        }
    }
}

pub fn collect_diagnostics(
    analysis: &FileAnalysis,
    module_index: &ModuleIndex,
    options: DiagnosticOptions,
) -> Vec<Diagnostic> {
    let diagnostics = collect_diagnostics_once(analysis, module_index, options);
    in_readable_text(analysis, diagnostics)
}

/// `diagnostics` without those that start in text the parser could not read.
/// What the build salvages there resolves and navigates, but a name it fails
/// to resolve says the text is broken, not that the name is wrong
/// (`docs/adr/error-recovery.md`).
pub fn in_readable_text(analysis: &FileAnalysis, mut diagnostics: Vec<Diagnostic>) -> Vec<Diagnostic> {
    if analysis.unreadable.is_empty() {
        return diagnostics;
    }
    diagnostics.retain(|d| {
        let readable = !analysis.unreadable_at(position_to_point(d.range.start));
        if !readable {
            crate::util::ghost_stats::count("diag.in_unreadable_text");
        }
        readable
    });
    diagnostics
}

fn collect_diagnostics_once(
    analysis: &FileAnalysis,
    module_index: &ModuleIndex,
    options: DiagnosticOptions,
) -> Vec<Diagnostic> {
    crate::util::ghost_stats::count("collect_diagnostics");
    // Two lints read every member access's receiver; one resolution serves
    // both. Rides the caller's session when it opened one.
    let _session = crate::model::witnesses::ResolutionSession::enter_with_receivers(module_index);
    let _pass = analysis.query_pass(Some(module_index));
    let mut diagnostics = Vec::new();

    // Plugin-emitted diagnostics (pattern lints) — already decided at
    // build time; here they only render.
    for pd in &analysis.plugin.diagnostics {
        diagnostics.push(Diagnostic {
            range: span_to_range(pd.span),
            severity: Some(match pd.severity {
                LintSeverity::Error => DiagnosticSeverity::ERROR,
                LintSeverity::Warning => DiagnosticSeverity::WARNING,
                LintSeverity::Info => DiagnosticSeverity::INFORMATION,
                LintSeverity::Hint => DiagnosticSeverity::HINT,
            }),
            code: Some(NumberOrString::String(pd.code.clone())),
            source: Some(format!("perl-lsp/{}", pd.plugin_id)),
            message: pd.message.clone(),
            ..Default::default()
        });
    }

    // Snapshot each `use` once: its bound set (local→remote) and, when the
    // producer is cached, the names on its (transitive) export surface. The
    // resolvability verdict for a given call name is then a map lookup against
    // this snapshot — the same logic as `classify_import`, but the surface walk
    // and `imported_names` allocation happen once per import instead of once per
    // (unresolved-ref × import) on every diagnostics publish (every keystroke).
    // Diagnostics need only the import + verdict, not the producer path or the
    // remote name `classify_import` also returns — so neither is computed here.
    // A `use` binds in its own package only, so the snapshot is taken per
    // package, the first time a ref in that package asks.
    struct ImportBinding<'a> {
        import: crate::model::file_analysis::ScopedImport<'a>,
        /// local → remote for everything this `use` brings into scope.
        bound: HashMap<String, String>,
        /// Names on the producer's export surface; `None` when not yet cached.
        exported: Option<std::collections::HashSet<String>>,
    }
    // The tail is ~87% unattributed after decode and hit-path overhead. These
    // four regions are the whole body of `collect_diagnostics` below the plugin
    // render, so their sum bounds the per-file cost from the inside rather than
    // by subtraction — which is the step that produced two wrong per-item costs
    // today.
    let snapshot = |scope| -> Vec<ImportBinding> {
        let _g_imports = crate::util::ghost_stats::ScopedNs::start("diag.1_import_bindings");
        analysis
            .imports
            .in_scope(scope)
            .map(|import| {
                // Union the export surface across EVERY candidate file of the
                // producer — a split exporter's surface (and thus a false
                // "not exported" verdict) must not hinge on the name-slot winner.
                let cands = module_index.visible_def_candidates(&import.module_name, Acquire::Land);
                let (bound, exported) = if !cands.is_empty() {
                    let mut bound: HashMap<String, String> = HashMap::new();
                    let mut all: std::collections::HashSet<String> = Default::default();
                    for c in &cands {
                        let surface = c.analysis.export_surface_with_index(&import.module_name, module_index);
                        bound.extend(crate::model::file_analysis::imported_names(import, &surface));
                        all.extend(surface.all_names());
                    }
                    (bound, Some(all))
                } else {
                    // Producer not cached yet: only an explicitly-named import can be
                    // judged `Brought` (tags / bare-use defaults need the surface).
                    let bound = import
                        .explicit_symbols()
                        .iter()
                        .map(|s| (s.local_name.clone(), s.remote().to_string()))
                        .collect();
                    (bound, None)
                };
                ImportBinding { import, bound, exported }
            })
            .collect()
    };
    let by_package: std::cell::RefCell<HashMap<&str, std::rc::Rc<Vec<ImportBinding>>>> =
        Default::default();
    let bindings_at = |at: tree_sitter::Point| -> std::rc::Rc<Vec<ImportBinding>> {
        let scope = analysis.import_scope_at(at);
        by_package
            .borrow_mut()
            .entry(scope.package())
            .or_insert_with(|| std::rc::Rc::new(snapshot(scope)))
            .clone()
    };

    // Best resolution of a call name across the imports in force at `at`:
    // `Brought` dominates `ExportedNotBrought`. Mirrors
    // `resolve_imported_function_classified` over the precomputed snapshot.
    let resolve_name = |name: &str, at: tree_sitter::Point| -> Option<(String, ImportResolution)> {
        let mut best: Option<(String, ImportResolution)> = None;
        for b in bindings_at(at).iter() {
            let res = if b.bound.contains_key(name) {
                ImportResolution::Brought
            } else if b.exported.as_ref().is_some_and(|e| e.contains(name)) {
                ImportResolution::ExportedNotBrought
            } else {
                continue;
            };
            if matches!(best, Some((_, ImportResolution::Brought))) {
                continue;
            }
            best = Some((b.import.module_name.clone(), res));
        }
        best
    };

    let _g_fn = crate::util::ghost_stats::ScopedNs::start("diag.2_unresolved_fn_loop");
    for r in analysis.refs().every() {
        if !matches!(r.kind, RefKind::FunctionCall { .. }) {
            continue;
        }
        let name = &r.target_name;

        // Skip package-qualified calls like Foo::bar()
        if crate::model::file_analysis::split_qualified(name, analysis.names()).0.is_some() {
            continue;
        }

        // Skip code deref calls like &{$var}()
        if name.starts_with('&') {
            continue;
        }

        // Names the Perl language owns never resolve to user code: the
        // model's builtin surface (the same authority the BUILTIN
        // resolution tier and builtin hover read) plus the indirect-object
        // constructor convention (`new Foo(...)` parses as a call named
        // `new`).
        if crate::model::builtins::is_builtin(name)
            || crate::model::conventions::is_constructor_name(name)
        {
            continue;
        }

        // Skip locally defined subs
        if analysis.symbols().declares(name) {
            continue;
        }

        // Single resolvability verdict — the same query goto-def reads, so a
        // name goto-def can jump to is never flagged as unresolved here (NAV
        // § (c)). `Brought` = the name is in scope (named in qw, pulled in by a
        // `:tag` selector against the producer surface, or auto-imported by a
        // bare `use`); `ExportedNotBrought` = importable but not yet in the qw
        // list → actionable hint.
        //
        // Bare-use auto-import deliberately treats `export_ok` as brought:
        // runtime exporters (Moose::Exporter->setup_import_methods etc.) record
        // their names in `export_ok` because the builder can't tell "runtime
        // default" from "explicit opt-in" at parse time, so flagging them
        // produced ~684 FPs (Moose::Util::TypeConstraints &c.). Traditional
        // opt-in `@EXPORT_OK` on a bare use is suppressed too — accepted.
        let range = span_to_range(r.span);
        let resolution = resolve_name(name, r.span.start);
        match resolution {
            Some((_, ImportResolution::Brought)) => continue,
            Some((module, ImportResolution::ExportedNotBrought)) => {
                diagnostics.push(Diagnostic {
                    range,
                    severity: Some(DiagnosticSeverity::HINT),
                    code: Some(NumberOrString::String(codes::UNRESOLVED_FUNCTION.into())),
                    source: Some("perl-lsp".into()),
                    message: format!(
                        "'{}' is exported by {} but not imported",
                        name, module,
                    ),
                    data: Some(serde_json::json!({
                        "module": module,
                        "function": name,
                    })),
                    ..Default::default()
                });
            }
            None => {
                // Search ALL cached modules for this function.
                let exporters = module_index.find_exporters(name);
                if !exporters.is_empty() {
                    let msg = if exporters.len() == 1 {
                        format!(
                            "'{}' is exported by {} (not yet imported)",
                            name, exporters[0],
                        )
                    } else {
                        format!(
                            "'{}' is exported by {} and {} other module(s)",
                            name,
                            exporters[0],
                            exporters.len() - 1,
                        )
                    };
                    diagnostics.push(Diagnostic {
                        range,
                        severity: Some(DiagnosticSeverity::HINT),
                        code: Some(NumberOrString::String(codes::UNRESOLVED_FUNCTION.into())),
                        source: Some("perl-lsp".into()),
                        message: msg,
                        data: Some(serde_json::json!({
                            "modules": exporters,
                            "function": name,
                        })),
                        ..Default::default()
                    });
                } else {
                    // HINT (not INFORMATION): an unresolved bareword call is
                    // often a genuinely-dynamic sub (AUTOLOAD, runtime glob
                    // install, a not-installed dep) the static walker can't see.
                    // Keep it the quietest visible severity so a Moose/AUTOLOAD-
                    // heavy codebase doesn't light up the Problems panel.
                    diagnostics.push(Diagnostic {
                        range,
                        severity: Some(DiagnosticSeverity::HINT),
                        code: Some(NumberOrString::String(codes::UNRESOLVED_FUNCTION.into())),
                        source: Some("perl-lsp".into()),
                        message: format!("'{}' is not defined in this file", name),
                        ..Default::default()
                    });
                }
            }
        }
    }

    drop(_g_fn);

    // Undeclared variables — what `use strict 'vars'` rejects. On by default:
    // a global nobody declared is the typo-shaped bug strict exists to catch.
    // A name an import binds is declared by its exporter. A bare or `:tag`
    // import whose producer isn't cached yet may bind any variable, so its
    // package stays silent until it resolves (resolution re-publishes).
    if !options.disable_missing_declaration {
        for r in analysis.undeclared_variable_uses() {
            let surface_unknown = bindings_at(r.span.start)
                .iter()
                .any(|b| b.exported.is_none() && b.import.needs_surface());
            if surface_unknown {
                continue;
            }
            let glob = crate::model::conventions::glob_of_variable(&r.target_name);
            let brought = |n: &str| matches!(resolve_name(n, r.span.start), Some((_, ImportResolution::Brought)));
            if brought(&r.target_name) || brought(&glob) {
                continue;
            }
            diagnostics.push(Diagnostic {
                range: span_to_range(r.span),
                severity: Some(DiagnosticSeverity::WARNING),
                code: Some(NumberOrString::String(codes::MISSING_DECLARATION.into())),
                source: Some("perl-lsp".into()),
                message: format!("'{}' is not declared (add `my` or `our`)", r.target_name),
                ..Default::default()
            });
        }
    }
    // A sub no call can reach: Perl compiles every definition of a name, an
    // `if` around them or not, and keeps the last.
    if !options.disable_sub_defined_again {
        diagnostics.extend(analysis.subs_defined_again().into_iter().map(|(sub, next)| Diagnostic {
            range: span_to_range(sub.selection_span),
            severity: Some(DiagnosticSeverity::WARNING),
            code: Some(NumberOrString::String(codes::SUB_DEFINED_AGAIN.into())),
            source: Some("perl-lsp".into()),
            message: format!("this '{}' never runs: line {} defines it again", sub.name, next.selection_span.start.row + 1),
            tags: Some(vec![tower_lsp::lsp_types::DiagnosticTag::UNNECESSARY]),
            ..Default::default()
        }));
    }
    // 5e: Unresolved method diagnostics for locally-defined classes.
    //
    // Core owns ONLY the true `UNIVERSAL::` surface — the methods every Perl
    // class answers regardless of framework. Everything framework-shaped
    // (DBIC's `DBIx::Class::Core` inheritance, Moose's meta) is declared by
    // the plugin that knows it, via the `meta_methods()` manifest, and
    // arrives baked on the analysis. A per-framework name list here would be
    // a partial enumeration that silently misses tomorrow's framework
    // (rule #10).
    //
    // Built once as a set, not scanned per ref: the loop below runs per
    // method-call ref (it carries its own ghost-stats region for that
    // reason), and the plugin half is an OPEN set — a third-party plugin can
    // declare as many meta-methods as it likes, so a linear scan here
    // degrades with the plugin roster rather than staying bounded.
    let implicitly_answered: std::collections::HashSet<&str> =
        ["new", "AUTOLOAD", "DESTROY", "can", "isa", "DOES", "VERSION"]
            .into_iter()
            .chain(analysis.plugin.meta_methods.iter().map(|s| s.as_str()))
            .collect();
    // True only when `class_name` is a class we can fully see and nothing in
    // its MRO answers `method_name`.
    let class_lacks_method = |class_name: &str, method_name: &str| -> bool {
        // Fire for classes we can fully see. Always-on: classes defined in
        // THIS file (high precision — you wrote it, the walker sees its
        // methods). Opt-in (D8): also cross-file-resolvable classes, so a
        // narrowed or cross-file-typed receiver is checked. A class that is
        // neither local nor cached is external/uninstalled — stay silent, we
        // can't enumerate its methods. The complete-ancestry valve below is
        // the shared honest-silent guard for both.
        let is_local_class = analysis.symbols().types_named(class_name).next().is_some();
        let is_cached_class =
            options.unresolved_method_cross_file && module_index.get_cached(class_name, Acquire::Land).is_some();
        if !is_local_class && !is_cached_class {
            return false;
        }

        // A local class must define ≥1 method we can see (else it's likely a
        // forward decl / external alias re-opened here). A cached cross-file
        // class is already a real module — its methods live in its analysis,
        // which `resolve_method_in_ancestors` consults below.
        let has_methods = is_cached_class
            || analysis.symbols().every().any(|s| {
                matches!(s.kind, FaSymKind::Sub | FaSymKind::Method)
                    && analysis.symbol_in_class(s.id, class_name)
            });
        if !has_methods {
            return false;
        }

        if analysis.resolve_method_in_ancestors(class_name, method_name, Some(module_index)).is_some() {
            return false;
        }

        // A class with `AUTOLOAD` anywhere in its MRO answers ANY method name at
        // runtime, so the static `sub` set isn't its real surface — stay silent
        // (the role-contracts diagnostic uses the same skip, file_analysis.rs).
        if analysis.resolve_method_in_ancestors(class_name, "AUTOLOAD", Some(module_index)).is_some() {
            return false;
        }

        // Honest-silent on an incomplete ISA chain: if `class_name` (or any
        // resolvable ancestor) names a parent we can't resolve in the
        // workspace or @INC, the method might be inherited from there. One
        // predicate gates EVERY invocant-typing path (`$self`/FirstParam and
        // direct `Pkg->m` alike), so they can't drift (rule #10).
        !analysis.class_has_unresolved_ancestor(class_name, Some(module_index))
    };
    let _g_meth = crate::util::ghost_stats::ScopedNs::start("diag.3_unresolved_method_loop");
    for r in analysis.refs().every() {
        let invocant = match &r.kind {
            // A plugin-bridged token is plugin-resolved, not a receiver we
            // can flag as an unresolved method — skip it.
            RefKind::MethodCall { invocant, .. } if !invocant.is_bridged() => invocant,
            _ => continue,
        };
        let method_name = &r.target_name;

        // Skip methods every class of its kind answers without declaring. A
        // construction is one: a class with no declared constructor still
        // constructs, and its token names the class, not a method.
        if r.constructs() || implicitly_answered.contains(method_name.as_str()) {
            continue;
        }

        // Skip SUPER::-qualified and other package-qualified method names.
        // `$self->SUPER::foo()` stores `target_name = "SUPER::foo"`; trying
        // to find a method literally named "SUPER::foo" in the MRO always
        // fails. Caller-side package dispatch (`Class::method`) is intentional
        // and not our job to validate here.
        use crate::model::conventions::MethodToken;
        if !matches!(MethodToken::parse(method_name), MethodToken::Bare(_)) {
            continue;
        }

        // A receiver the code writes has its classes checked, and only the
        // classes its value states (`ReceiverPolicy::Stated`): an
        // enclosing-class guess would manufacture warnings on untyped
        // invocants.
        if !invocant.is_stated_by_code() {
            continue;
        }
        let classes = analysis.receiver_classes(r, Some(module_index), ReceiverPolicy::Stated);

        // Each arm is checked on its own, so a union receiver warns for the
        // arms that lack the method even when another arm answers it — the
        // call dies at runtime for exactly those values.
        let missing: Vec<&str> = classes.iter().filter(|cn| class_lacks_method(cn, method_name)).collect();
        if missing.is_empty() {
            continue;
        }
        let in_classes = missing.join(" or ");
        let message = if classes.single().is_none() {
            format!("'{}' is not defined in {}, which {} may be", method_name, in_classes, analysis.receiver_label(r))
        } else {
            format!("'{}' is not defined in {}", method_name, in_classes)
        };

        diagnostics.push(Diagnostic {
            range: span_to_range(r.span),
            severity: Some(DiagnosticSeverity::HINT),
            code: Some(NumberOrString::String(codes::UNRESOLVED_METHOD.into())),
            source: Some("perl-lsp".into()),
            message,
            ..Default::default()
        });
    }

    // 5g: undef-deref (D1) — a method or code call on a receiver the
    // lattice proves is `Undef` at that point (the `else` of `if defined`,
    // the fall-through after `return if defined`, an `unless defined` body);
    // an element deref autovivifies instead.
    // Runtime is a hard die. Maximal confidence — the type *is* undef, not
    // *may be* — so this is always-on `WARNING`, the one narrowing diagnostic
    // that doesn't wait behind an opt-in flag (rule #10: it reads the type
    // at the use point, never the syntax). See docs/adr/narrowing-diagnostics.md.
    // D2 (`optional-deref`) shares this same lattice read: a receiver typed
    // `Optional<T>` at an UNGUARDED use point — narrowing already strips the
    // `Optional` wherever a `defined`/`blessed` guard dominates, so a
    // surviving `Optional` here is unguarded by construction. "May be undef",
    // not "is" → opt-in, INFORMATION, with a guard-insertion quick-fix.
    // Both, and a receiver read where nothing proved it present, are the
    // model's verdict on the site (`deref_verdict`); this only words it.
    for site in analysis.deref_receiver_sites(Some(module_index)) {
        use crate::model::file_analysis::{HopedRead, UndefAtDeref, UseVerdict};
        let verdict = analysis.deref_verdict(&site, Some(module_index));
        let (receiver, access) = (&site.receiver, site.form.access_phrase());
        // The guard quick-fix reads the receiver back to synthesize
        // `return unless defined $r;`.
        let guardable = || Some(serde_json::json!({ "receiver": receiver }));
        let undef = match verdict.undef {
            Some(UndefAtDeref::Is) => Some((
                DiagnosticSeverity::WARNING,
                codes::UNDEF_DEREF,
                format!("'{receiver}' is undef here; {access} on it dies at runtime"),
                None,
            )),
            Some(UndefAtDeref::MayBe) if options.optional_deref => Some((
                DiagnosticSeverity::INFORMATION,
                codes::OPTIONAL_DEREF,
                format!("'{receiver}' may be undef here; {access} on it could die — guard with `defined`"),
                guardable(),
            )),
            Some(UndefAtDeref::Unproven(read)) => match read {
                HopedRead::Index => options.unchecked_index.then_some((codes::UNCHECKED_INDEX, "an index the list may not reach")),
                HopedRead::Key => options.unchecked_key.then_some((codes::UNCHECKED_KEY, "a key the hash may lack")),
            }
            .map(|(code, read)| {
                (
                    DiagnosticSeverity::INFORMATION,
                    code,
                    format!("'{receiver}' was read at {read}, so it may be undef; {access} on it could die — guard with `defined`"),
                    guardable(),
                )
            }),
            Some(UndefAtDeref::MayBe) | None => None,
        };
        if let Some((severity, code, message, data)) = undef {
            diagnostics.push(Diagnostic {
                range: span_to_range(site.span),
                severity: Some(severity),
                code: Some(NumberOrString::String(code.into())),
                source: Some("perl-lsp".into()),
                data,
                message,
                ..Default::default()
            });
        }

        // D6 — what the deref makes of its receiver, arm by arm: every arm
        // dies on it (a runtime die), some do (a path that dies), or no
        // value reaches it (the code never runs). A use no value reaches is
        // dead code, said whatever the options: the guard around it already
        // rules out every value it could have.
        let found = match verdict.takes {
            UseVerdict::Takes => None,
            UseVerdict::Dies(_) | UseVerdict::MayDie(_) if !options.deref_shape => None,
            UseVerdict::Dies(dropped) => Some((
                DiagnosticSeverity::WARNING,
                codes::DEREF_SHAPE_MISMATCH,
                format!("'{receiver}' is {} here; {access} dies at runtime", render_arms(analysis, &dropped)),
                None,
            )),
            UseVerdict::MayDie(dropped) => Some((
                DiagnosticSeverity::HINT,
                codes::DEREF_MAY_DIE,
                format!("'{receiver}' may be {} here; {access} dies on that path", render_arms(analysis, &dropped)),
                None,
            )),
            UseVerdict::NeverRuns => Some((
                DiagnosticSeverity::WARNING,
                codes::NEVER_RUNS,
                format!("this branch never runs: no value of '{receiver}' reaches here"),
                Some(vec![tower_lsp::lsp_types::DiagnosticTag::UNNECESSARY]),
            )),
        };
        if let Some((severity, code, message, tags)) = found {
            diagnostics.push(Diagnostic {
                range: span_to_range(site.span),
                severity: Some(severity),
                code: Some(NumberOrString::String(code.into())),
                source: Some("perl-lsp".into()),
                message,
                tags,
                ..Default::default()
            });
        }
    }

    if options.override_breaks_parent {
        for b in analysis.child_contract_breaches(Some(module_index)) {
            diagnostics.extend(render_contract_breach(analysis, &b));
        }
    }

    if options.misspelled_class {
        for m in analysis.misspelled_class_tests(Some(module_index)) {
            diagnostics.push(Diagnostic {
                range: span_to_range(m.span),
                severity: Some(DiagnosticSeverity::INFORMATION),
                code: Some(NumberOrString::String("misspelled-class".into())),
                source: Some("perl-lsp".into()),
                message: format!("no class is named '{}'; did you mean '{}'?", m.name, m.near.join("' or '")),
                ..Default::default()
            });
        }
    }

    // D3/D4 — a guard whose outcome the lattice already fixes: redundant
    // (always true → the `else` is dead) or contradictory (always false →
    // the `then` is dead). Opt-in; gated hard on confident prior types in
    // `guard_redundancies` (rule #10 — the type answers, never the syntax).
    if options.redundant_guard {
        for g in analysis.guard_redundancies(Some(module_index)) {
            let code = match g.verdict {
                GuardVerdict::AlwaysTrue => "redundant-guard",
                GuardVerdict::AlwaysFalse => "contradictory-guard",
            };
            let message = render_guard_message(analysis, &g);
            diagnostics.push(Diagnostic {
                range: span_to_range(g.span),
                severity: Some(DiagnosticSeverity::INFORMATION),
                code: Some(NumberOrString::String(code.into())),
                source: Some("perl-lsp".into()),
                message,
                ..Default::default()
            });
        }
    }

    // An import a method call finds ahead of the inherited method of its
    // name, at the word that brings it (the `use` when none does).
    for h in analysis.imports_hiding_methods(module_index) {
        let word = analysis.refs().inside(h.span).find(|r| r.target_name == h.name);
        diagnostics.push(Diagnostic {
            range: span_to_range(word.map_or(h.span, |r| r.span)),
            severity: Some(DiagnosticSeverity::WARNING),
            code: Some(NumberOrString::String(codes::IMPORT_HIDES_METHOD.into())),
            source: Some("perl-lsp".into()),
            message: format!(
                "'{name}' imported from {} hides the method {}::{name}: calling it on {} runs the import",
                h.module, h.hidden_on, h.package, name = h.name,
            ),
            ..Default::default()
        });
    }

    // 5f: role-requires-unfulfilled — the composer-mismatch contract
    // check (docs/adr/role-contracts.md). WARNING, not HINT: Perl
    // dies at composition time for this. Anchored to the `with 'Role'`
    // PackageRef inside the composing package; the package decl is the
    // fallback (e.g. the parent edge came from a raw `@ISA` push). The
    // parent edge carries the identity, so the ref's spelling resolves first.
    for u in analysis.unfulfilled_role_requires(Some(module_index)) {
        let span = analysis
            .refs()
            .every()
            .find(|r| {
                matches!(r.kind, RefKind::PackageRef)
                    && analysis.spelled_identity(r) == u.via_parent
                    && analysis.package_at(r.span.start) == Some(u.package.as_str())
            })
            .map(|r| r.span)
            .or_else(|| {
                analysis
                    .symbols()
                    .named(&u.package)
                    .find(|s| {
                        matches!(s.kind, FaSymKind::Package | FaSymKind::Class)
})
                    .map(|s| s.selection_span)
            });
        let Some(span) = span else { continue };
        diagnostics.push(Diagnostic {
            range: span_to_range(span),
            severity: Some(DiagnosticSeverity::WARNING),
            code: Some(NumberOrString::String(codes::ROLE_REQUIRES_UNFULFILLED.into())),
            source: Some("perl-lsp".into()),
            message: format!(
                "role {} requires '{}'; {} does not provide it",
                u.role, u.name, u.package,
            ),
            ..Default::default()
        });
    }

    drop(_g_meth);

    // 5h: helper-not-loaded — the entrypoint-scan lint
    // (docs/prompt-helper-consumption.md). A method call whose
    // ONLY resolution is a plugin bridge from a WORKSPACE module that
    // no workspace file loads (imports literally or via the SyntheticUse
    // a `plugin 'X'` line emits). Installed CPAN plugins are exempt —
    // the "downloaded = intended" policy keeps resolution generous and
    // makes precision this lint's job. HINT severity.
    {
        use crate::model::conventions::MethodToken;
        let mut seen: std::collections::HashSet<(String, String)> = Default::default();
        let _g_narrow = crate::util::ghost_stats::ScopedNs::start("diag.4_helper_not_loaded");
        for r in analysis.refs().every() {
            let RefKind::MethodCall { invocant, .. } = &r.kind else { continue };
            let method_name = &r.target_name;
            if !matches!(MethodToken::parse(method_name), MethodToken::Bare(_)) {
                continue;
            }
            // The same receivers the unresolved-method lint checks.
            if !invocant.is_stated_by_code() {
                continue;
            }
            let classes = analysis.receiver_classes(r, Some(module_index), ReceiverPolicy::Stated);
            // The helper's provider on whichever class the receiver may be
            // bridges it.
            // One hint per (class, helper) per file — the fix is one
            // `plugin` line, not one per call site.
            let fresh: Vec<&str> =
                classes.iter().filter(|c| seen.insert((c.to_string(), method_name.clone()))).collect();
            let Some(provider) = fresh.iter().find_map(|class_name| {
                analysis.bridged_helper_provider(class_name, method_name, Some(module_index))
            }) else {
                continue;
            };
            if !module_index.is_workspace_module(&provider) {
                continue;
            }
            if analysis.imports.iter().any(|i| i.module_name == provider)
                || module_index.is_module_loaded(&provider)
            {
                continue;
            }
            diagnostics.push(Diagnostic {
                range: span_to_range(r.span),
                severity: Some(DiagnosticSeverity::HINT),
                code: Some(NumberOrString::String(codes::HELPER_NOT_LOADED.into())),
                source: Some("perl-lsp".into()),
                message: format!(
                    "'{}' is provided by {}, which no workspace entrypoint loads",
                    method_name, provider,
                ),
                ..Default::default()
            });
        }
    }

    // Opt-in `unresolved-dispatch`: a known dispatch verb whose receiver
    // couldn't be typed, so we can't tell if the dispatch applies. Fires ONLY
    // on `ReceiverUntyped` (a real typing gap), never on `DoesNotApply` — the
    // 3-way `GateResult` keeps the two apart so the diagnostic can't spew on
    // every unrelated receiver. QA/plugin-author tool, hence default-off.
    if options.unresolved_dispatch {
        let _g_dispatch =
            crate::util::ghost_stats::ScopedNs::start("diag.5_unresolved_dispatch");
        for untyped in analysis.untyped_dispatches(Some(module_index)) {
            diagnostics.push(Diagnostic {
                range: span_to_range(untyped.call_span),
                severity: Some(DiagnosticSeverity::INFORMATION),
                code: Some(NumberOrString::String(codes::UNRESOLVED_DISPATCH.into())),
                source: Some("perl-lsp".into()),
                message: format!(
                    "dispatch verb '{}' fired on an untyped receiver; can't confirm it dispatches into {}",
                    untyped.dispatcher, untyped.gate,
                ),
                ..Default::default()
            });
        }
    }

    // Unknown-hash-key: reads of keys a CLOSED structural shape doesn't
    // define, in both spellings — variable base (`$config->{typo}`) and
    // expression base (`cfg()->{typo}`). Detection and the trust gates live
    // on the seams (`closed_shape_key_typos` / `projected_key_typos`);
    // here the site renders. HINT severity, per the quiet-by-design
    // diagnostics convention; long key lists elide past five.
    let _g_hashkey = crate::util::ghost_stats::ScopedNs::start("diag.6_unknown_hash_key");
    for site in analysis
        .closed_shape_key_typos(Some(module_index))
        .into_iter()
        .chain(analysis.projected_key_typos(Some(module_index)))
    {
        let mut known: Vec<&str> =
            site.known_keys.iter().map(String::as_str).take(5).collect();
        if site.known_keys.len() > 5 {
            known.push("...");
        }
        let keys = if known.is_empty() {
            "no keys".to_string()
        } else {
            format!("keys: {}", known.join(", "))
        };
        let message = match &site.spelling {
            Some(base) => {
                format!("key '{}' is not in {}'s literal shape ({keys})", site.key, base)
            }
            None => format!(
                "key '{}' is not in this expression's literal shape ({keys})",
                site.key,
            ),
        };
        diagnostics.push(Diagnostic {
            range: span_to_range(site.span),
            severity: Some(DiagnosticSeverity::HINT),
            code: Some(NumberOrString::String(codes::UNKNOWN_HASH_KEY.into())),
            message,
            ..Default::default()
        });
    }

    diagnostics.extend(list_in_pairs_diagnostics(analysis, module_index));
    diagnostics
}

/// The arms of a receiver a message names.
fn render_arms(analysis: &FileAnalysis, arms: &[InferredType]) -> String {
    arms.iter().map(|t| analysis.render_type(t)).collect::<Vec<_>>().join(" or ")
}

/// One finding per place that gives the value, worded from the parent's side:
/// what its code does with the result, then what this hands it.
fn render_contract_breach(analysis: &FileAnalysis, b: &crate::model::file_analysis::ContractBreach) -> Vec<Diagnostic> {
    use crate::model::file_analysis::{ContractGives, ContractNeed};
    use crate::model::witnesses::RefRep;
    let caller = format!("{}::{}", b.caller.class, b.caller.method);
    let uses = match b.needs {
        ContractNeed::Object => format!("{caller} calls a method on what {} returns", b.method),
        ContractNeed::Reference(rep) => {
            let rep = match rep {
                RefRep::Hash => "a hash",
                RefRep::Array => "an array",
                RefRep::Code => "a code reference",
            };
            format!("{caller} uses what {} returns as {rep}", b.method)
        }
    };
    let gives = match (&b.gives, b.provider.is_some()) {
        (ContractGives::Undef { always: true }, _) => "is undef".to_string(),
        (ContractGives::Undef { always: false }, _) => "may be undef".to_string(),
        (ContractGives::Arms { arms, all: true }, _) | (ContractGives::Arms { arms, .. }, false) => format!("is {}", render_arms(analysis, arms)),
        (ContractGives::Arms { arms, all: false }, true) => format!("may be {}", render_arms(analysis, arms)),
    };
    let message = match &b.provider {
        None => format!("{uses} (`{}`), but this {gives}", b.value),
        Some(p) => format!("{uses} (`{}`), but in {} it comes from {p}, where it {gives}", b.value, b.class),
    };
    let severity = match b.gives {
        ContractGives::Undef { .. } => DiagnosticSeverity::HINT,
        ContractGives::Arms { .. } => DiagnosticSeverity::WARNING,
    };
    let related = b.caller.path.as_ref().and_then(|p| tower_lsp::lsp_types::Url::from_file_path(p).ok()).map(|uri| {
        vec![tower_lsp::lsp_types::DiagnosticRelatedInformation {
            location: tower_lsp::lsp_types::Location { uri, range: span_to_range(b.caller.site) },
            message: format!("{caller} uses it here"),
        }]
    });
    b.at.iter()
        .map(|at| Diagnostic {
            range: span_to_range(*at),
            severity: Some(severity),
            code: Some(NumberOrString::String(codes::OVERRIDE_BREAKS_PARENT.into())),
            source: Some("perl-lsp".into()),
            message: message.clone(),
            related_information: related.clone(),
            ..Default::default()
        })
        .collect()
}

/// Render a D3/D4 verdict into its user-facing message. The phrasing lives
/// here in the adapter, not on the neutral `FileAnalysis` IR — a per-language
/// concern in the multi-language design (`language_driver.rs`).
fn render_guard_message(
    analysis: &FileAnalysis,
    g: &crate::model::file_analysis::GuardRedundancy,
) -> String {
    use crate::model::file_analysis::{ClassTest, GuardPredicate};
    let subject = &g.subject;
    let fact = match (g.satisfied, &g.predicate) {
        (true, GuardPredicate::Defined) => format!("'{subject}' is always defined here"),
        (false, GuardPredicate::Defined) => format!("'{subject}' is undef here"),
        (true, GuardPredicate::IsType(t, _)) => format!("'{subject}' is already {}", analysis.render_type(t)),
        (false, GuardPredicate::IsType(t, ClassTest::InstanceOf)) => format!("'{subject}' is not {} here", analysis.render_type(t)),
        (false, GuardPredicate::IsType(t, ClassTest::Exactly)) => format!("'{subject}' is never exactly {} here", analysis.render_type(t)),
    };
    let consequence = match g.verdict {
        GuardVerdict::AlwaysTrue => "this guard is redundant",
        GuardVerdict::AlwaysFalse => "this guard can never pass",
    };
    format!("{fact}; {consequence}")
}
