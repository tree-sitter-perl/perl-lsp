//! The checks: one table of them, what each reads, and the one place they run
//! (`docs/adr/checks-declare-inputs.md`).
//!
//! A check is a row here and a plain function. The function is handed the
//! inputs its row lists and a place to put what it finds, so it can read
//! nothing it did not list. An input is worked out the first time a check that
//! is on asks for it, once per file, and dropped with the file.

mod derefs;
mod inputs;

use super::*;
use crate::model::checks::Check;
use crate::util::timings;
use inputs::{Derefs, Input, Inputs};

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
    ($($check:ident $severity:ident on($on:expr) reads($($input:ident),+) => $run:path;)*) => {
        const ROWS: &[Row] = &[$(Row {
            check: Check::$check,
            severity: DiagnosticSeverity::$severity,
            on: $on,
            reads: &[$($input::NAME),+],
            run: |inputs, out| $run($(inputs.read::<$input>()),+, out),
        }),*];
    };
}

rows! {
    // The type *is* undef there, not *may be*, and Perl dies on it, so this
    // one waits behind no option.
    UndefDeref         WARNING     on(|_| true)              reads(Derefs) => derefs::undef;
    OptionalDeref      INFORMATION on(|o| o.optional_deref)  reads(Derefs) => derefs::optional;
    UncheckedIndex     INFORMATION on(|o| o.unchecked_index) reads(Derefs) => derefs::unchecked_index;
    UncheckedKey       INFORMATION on(|o| o.unchecked_key)   reads(Derefs) => derefs::unchecked_key;
    DerefShapeMismatch WARNING     on(|o| o.deref_shape)     reads(Derefs) => derefs::shape_mismatch;
    DerefMayDie        HINT        on(|o| o.deref_shape)     reads(Derefs) => derefs::may_die;
    // Dead code whatever the options: the guard around it already rules out
    // every value it could have.
    NeverRuns          WARNING     on(|_| true)              reads(Derefs) => derefs::never_runs;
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

/// Every check that is on, over one file. The caller holds the file's pass
/// (`FileAnalysis::query_pass`), so the inputs share its answers.
pub(super) fn run(analysis: &FileAnalysis, module_index: &ModuleIndex, options: &DiagnosticOptions) -> Vec<Finding> {
    let inputs = Inputs::of(analysis, module_index);
    let mut found = Vec::new();
    for row in ROWS.iter().filter(|row| (row.on)(options)) {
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
            ROWS.iter().filter(|r| r.reads.contains(&part.name) && ran(r.check.name())).map(|r| r.check.name()).collect();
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
