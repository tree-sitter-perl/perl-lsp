//! The checks: one table of them, what each reads, and the one place they run
//! (`docs/adr/checks-declare-inputs.md`).
//!
//! A check is a row here and a plain function. The function is handed the
//! inputs its row lists and a place to put what it finds, so it can read
//! nothing it did not list. An input is worked out the first time a check that
//! is on asks for it, once per file, and dropped with the file.

mod classes;
mod derefs;
mod inputs;
mod names;
mod packs;
mod plugins;
mod values;

use super::*;
use crate::build::language_driver::LanguageRegistry;
use crate::build::plugin::{plugin_registry, PluginRegistry};
use crate::model::checks::Check;
use crate::util::timings;
use inputs::*;

/// One check, as its row says it.
struct Row {
    check: Check,
    /// What it reports at.
    severity: DiagnosticSeverity,
    on: fn(&DiagnosticOptions) -> bool,
    /// The inputs it is handed, by name.
    reads: &'static [&'static str],
    run: fn(&Inputs, &mut Findings),
}

macro_rules! rows {
    ($table:ident: $($check:ident $severity:ident on($on:expr) reads($($input:ident),+) => $run:path;)*) => {
        const $table: &[Row] = &[$(Row {
            check: Check::$check,
            severity: DiagnosticSeverity::$severity,
            on: $on,
            reads: &[$($input::NAME),+],
            run: |inputs, out| $run($(inputs.read::<$input>()),+, out),
        }),*];
    };
}

rows! { PERL:
    UnresolvedFunction      HINT        on(|_| true)                            reads(Calls) => names::unresolved_function;
    MissingDeclaration      WARNING     on(|o| !o.disable_missing_declaration)  reads(Undeclared) => names::missing_declaration;
    ModuleNotInstalled      HINT        on(|_| true)                            reads(Calls, Undeclared, MissingModules) => names::module_not_installed;
    SubDefinedAgain         WARNING     on(|o| !o.disable_sub_defined_again)    reads(Redefined) => classes::sub_defined_again;
    // One check at two reaches; the option picks the row.
    UnresolvedMethod        HINT        on(|o| !o.unresolved_method_cross_file) reads(MethodCalls) => names::unresolved_method;
    UnresolvedMethod        HINT        on(|o| o.unresolved_method_cross_file)  reads(MethodCalls) => names::unresolved_method_anywhere;
    // The type *is* undef there, not *may be*, and Perl dies on it, so this
    // one waits behind no option.
    UndefDeref              WARNING     on(|_| true)                            reads(Derefs) => derefs::undef;
    OptionalDeref           INFORMATION on(|o| o.optional_deref)                reads(Derefs) => derefs::optional;
    UncheckedIndex          INFORMATION on(|o| o.unchecked_index)               reads(Derefs) => derefs::unchecked_index;
    UncheckedKey            INFORMATION on(|o| o.unchecked_key)                 reads(Derefs) => derefs::unchecked_key;
    DerefShapeMismatch      WARNING     on(|o| o.deref_shape)                   reads(Derefs) => derefs::shape_mismatch;
    DerefMayDie             HINT        on(|o| o.deref_shape)                   reads(Derefs) => derefs::may_die;
    // Dead code whatever the options: the guard around it already rules out
    // every value it could have.
    NeverRuns               WARNING     on(|_| true)                            reads(Derefs) => derefs::never_runs;
    OverrideBreaksParent    WARNING     on(|o| o.override_breaks_parent)        reads(ParentUses) => classes::override_breaks_parent;
    ArgumentBreaksSub       WARNING     on(|o| !o.disable_argument_breaks_sub)  reads(BrokenArguments) => values::argument_breaks_sub;
    ArgumentMayBreakSub     HINT        on(|o| o.argument_may_break_sub)        reads(BrokenArguments) => values::argument_may_break_sub;
    MisspelledClass         INFORMATION on(|o| o.misspelled_class)              reads(ClassTests) => values::misspelled_class;
    RedundantGuard          INFORMATION on(|o| o.redundant_guard)               reads(Guards) => values::redundant_guard;
    ContradictoryGuard      INFORMATION on(|o| o.redundant_guard)               reads(Guards) => values::contradictory_guard;
    ImportHidesMethod       WARNING     on(|_| true)                            reads(HidingImports) => classes::import_hides_method;
    RoleRequiresUnfulfilled WARNING     on(|_| true)                            reads(RoleNeeds) => classes::role_requires_unfulfilled;
    HelperNotLoaded         HINT        on(|_| true)                            reads(MethodCalls) => names::helper_not_loaded;
    UnresolvedDispatch      INFORMATION on(|o| o.unresolved_dispatch)           reads(Dispatches) => values::unresolved_dispatch;
    UnknownHashKey          HINT        on(|_| true)                            reads(KeyReads) => values::unknown_hash_key;
    ListInPairs             WARNING     on(|_| true)                            reads(PairLists) => values::list_in_pairs;
}

rows! { PACKS:
    ArgumentBreaksSub    WARNING     on(|o| !o.disable_argument_breaks_sub) reads(BrokenArguments) => values::argument_breaks_sub;
    MemberAccessOperator WARNING     on(|_| true)            reads(ArrowUses) => packs::member_access_operator;
    MemberAccessPeel     WARNING     on(|_| true)            reads(ArrowUses) => packs::member_access_peel;
    ResolvedByWidening   INFORMATION on(|_| true)            reads(UndeclaredNames) => packs::resolved_by_widening;
    UnresolvedClass      WARNING     on(|_| true)            reads(UndeclaredNames) => packs::unresolved_class;
    UnresolvedFunction   WARNING     on(|_| true)            reads(UndeclaredNames) => packs::unresolved_function;
    UnresolvedMethod     WARNING     on(|_| true)            reads(MethodCalls) => names::unresolved_method_anywhere;
    ReadonlyWrite        WARNING     on(|_| true)            reads(MemberWrites) => packs::readonly_write;
    UseAfterMove         WARNING     on(|o| o.use_after_move) reads(MovedReads) => packs::use_after_move;
}

/// The checks a file's language has: Perl's own, or those the other
/// languages share.
fn rows_for(analysis: &FileAnalysis) -> &'static [Row] {
    match LanguageRegistry::is_pack_language(&analysis.language) {
        true => PACKS,
        false => PERL,
    }
}

/// Where a check puts what it finds. It holds the row's check and severity,
/// so a function reports under its own name and no other.
struct Findings {
    check: Check,
    severity: DiagnosticSeverity,
    found: Vec<Finding>,
}

impl Findings {
    fn at(&mut self, span: Span, message: impl Into<String>) {
        self.with(span, message, |f| f);
    }

    /// As `at`, with something more on the finding.
    fn with(&mut self, span: Span, message: impl Into<String>, more: impl FnOnce(Finding) -> Finding) {
        self.found.push(more(Finding::new(self.check, span, self.severity, message)));
    }
}

/// Every check that is on, over one file, after what its plugins found.
pub(super) fn run(analysis: &FileAnalysis, module_index: &ModuleIndex, options: &DiagnosticOptions) -> Vec<Finding> {
    let plugins = plugin_registry(LanguageRegistry::served().id());
    run_with(analysis, module_index, Some(&plugins), rows_for(analysis).iter().filter(|row| (row.on)(options)))
}

/// What the checks `named` find, on or off, at their widest reach. No other
/// check runs.
pub(super) fn run_named(analysis: &FileAnalysis, module_index: &ModuleIndex, named: &[Check]) -> Vec<Finding> {
    let widest = DiagnosticOptions::every_check();
    run_with(analysis, module_index, None, rows_for(analysis).iter().filter(|row| named.contains(&row.check) && (row.on)(&widest)))
}

/// What one check finds, on or off, whatever language the test wrote.
#[cfg(test)]
pub fn found_by(check: Check, analysis: &FileAnalysis, module_index: &ModuleIndex) -> Vec<Finding> {
    let widest = DiagnosticOptions::every_check();
    run_with(analysis, module_index, None, PERL.iter().chain(PACKS).filter(|row| row.check == check && (row.on)(&widest)))
}

/// What the plugins of `registry` find.
#[cfg(test)]
pub fn found_by_plugins(registry: &PluginRegistry, analysis: &FileAnalysis, module_index: &ModuleIndex) -> Vec<Finding> {
    run_with(analysis, module_index, Some(registry), std::iter::empty())
}

fn run_with<'r>(
    analysis: &FileAnalysis,
    module_index: &ModuleIndex,
    plugins: Option<&PluginRegistry>,
    rows: impl Iterator<Item = &'r Row>,
) -> Vec<Finding> {
    crate::util::ghost_stats::count("collect_diagnostics");
    // One resolution of each receiver, and one pass of answers, serve every
    // input. Both ride the caller's when it opened them.
    let _session = crate::model::witnesses::ResolutionSession::enter_with_receivers(module_index);
    let _pass = analysis.query_pass(Some(module_index));
    let file = File::new(analysis, module_index);
    let inputs = Inputs::of(&file);
    let mut found = plugins.map_or_else(Vec::new, |registry| plugins::run(&file, registry));
    for row in rows {
        let mut out = Findings { check: row.check, severity: row.severity, found: Vec::new() };
        let _part = timings::check_part(row.check.name());
        (row.run)(&inputs, &mut out);
        found.append(&mut out.found);
    }
    found
}

/// `--check --timings`: the time each input and each check took over the run,
/// slowest first, and which checks read each input.
pub fn report_check_timings() {
    let mut parts = timings::check_parts();
    if parts.is_empty() {
        return;
    }
    parts.sort_by_key(|p| std::cmp::Reverse(p.own));
    let ran = |check: &str| parts.iter().any(|p| p.name == check);
    eprintln!("\n=== time per check and per input (added up over threads, each without what it waited for) ===");
    eprintln!("{:>10}  {:>8}  what", "ms", "files");
    for part in &parts {
        let readers: Vec<&str> =
            PERL.iter().chain(PACKS).filter(|r| r.reads.contains(&part.name) && ran(r.check.name())).map(|r| r.check.name()).collect();
        let what = match &readers[..] {
            [] => format!("check  {}", part.name),
            readers => format!("input  {}, read by {}", part.name.trim_start_matches(inputs::PREFIX), readers.join(", ")),
        };
        eprintln!("{:>10.3}  {:>8}  {what}", part.own.as_secs_f64() * 1000.0, part.times);
    }
}

#[cfg(test)]
#[path = "checks_tests.rs"]
mod tests;
