//! Diagnostics: unresolved names, the narrowing family, `DiagnosticOptions`.

use crate::model::checks::Check;
use super::*;

/// `resolved-by-widening`: a class or function reference whose identity
/// nothing indexed declares, answered by a same-leaf one of another
/// namespace (`FileAnalysis::widened_references`). Always on, because the
/// widened answer is a guess every verb now acts on; the lookup is the
/// file's own scope, so only a use-map language reaches it.
pub fn widening_diagnostics(analysis: &FileAnalysis, module_index: &ModuleIndex) -> Vec<Finding> {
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
        .map(|w| Finding::new(Check::ResolvedByWidening, w.span, DiagnosticSeverity::INFORMATION, format!(
                "nothing indexed declares `{}`; resolved by its leaf to `{}`",
                w.named, w.resolved
            )))
        .collect()
}

/// `readonly-write`: a member written where it may not be set
/// (`FileAnalysis::misplaced_member_writes`). Always on: from outside the
/// member's set scope, or again once set, it fails at runtime every time
/// (WARNING); a write-once member set by its class family outside a
/// constructor is bad form (HINT).
/// One code at two severities, so one switch silences the family. Resolves
/// through the file's own scope, as navigation does.
pub fn readonly_write_diagnostics(analysis: &FileAnalysis, module_index: &ModuleIndex) -> Vec<Finding> {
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
            Finding::new(Check::ReadonlyWrite, w.span, severity, message)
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
    /// Every check on. Names each field, so a new one is given its side here.
    pub fn every_check() -> Self {
        DiagnosticOptions {
            unresolved_dispatch: true,
            use_after_move: true,
            unresolved_method_cross_file: true,
            optional_deref: true,
            redundant_guard: true,
            misspelled_class: true,
            deref_shape: true,
            disable_missing_declaration: false,
            disable_sub_defined_again: false,
            unchecked_index: true,
            unchecked_key: true,
            override_breaks_parent: true,
        }
    }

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
    let _file = crate::util::timings::current_file_scope(crate::util::slow_files::Work::Checking, analysis.origin());
    reported(analysis, module_index, super::checks::run(analysis, module_index, &options), || {
        super::checks::run(analysis, module_index, &DiagnosticOptions::every_check())
    })
}

/// The arms of a receiver a message names.
pub(super) fn render_arms(analysis: &FileAnalysis, arms: &[InferredType]) -> String {
    arms.iter().map(|t| analysis.render_type(t)).collect::<Vec<_>>().join(" or ")
}
