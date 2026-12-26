//! A finding: what a check has to say, before the file is asked whether to
//! show it.

use super::*;
use crate::model::checks::Check;
use crate::model::file_analysis::{IgnoreCover, PluginDiagnostic};
use std::collections::HashSet;

/// Who a diagnostic says made it; a plugin's says `perl-lsp/<plugin>`.
const SOURCE: &str = "perl-lsp";

/// One finding. Its diagnostic is private: a finding is made only from a
/// [`Check`] or a plugin's own diagnostic, and becomes a protocol diagnostic
/// only through `reported`, so no check can skip either.
#[derive(Debug, Clone)]
pub struct Finding(Diagnostic);

impl Finding {
    pub fn new(check: Check, span: Span, severity: DiagnosticSeverity, message: impl Into<String>) -> Self {
        Finding(Diagnostic {
            range: span_to_range(span),
            severity: Some(severity),
            code: Some(NumberOrString::String(check.name().into())),
            source: Some(SOURCE.into()),
            message: message.into(),
            ..Default::default()
        })
    }

    /// The severity words are the plugin's; one core doesn't know degrades to
    /// a hint rather than shouting.
    pub fn of_plugin(pd: &PluginDiagnostic) -> Self {
        Finding(Diagnostic {
            range: span_to_range(pd.span),
            severity: Some(match pd.severity.as_str() {
                "error" => DiagnosticSeverity::ERROR,
                "warning" => DiagnosticSeverity::WARNING,
                "info" => DiagnosticSeverity::INFORMATION,
                _ => DiagnosticSeverity::HINT,
            }),
            code: Some(NumberOrString::String(pd.code.clone())),
            source: Some(format!("{SOURCE}/{}", pd.plugin_id)),
            message: pd.message.clone(),
            ..Default::default()
        })
    }

    /// What the finding's quick fix reads back.
    pub fn with_data(mut self, data: impl Into<Option<serde_json::Value>>) -> Self {
        self.0.data = data.into();
        self
    }

    /// The text can go: editors fade it.
    pub fn unnecessary(mut self) -> Self {
        self.0.tags = Some(vec![DiagnosticTag::UNNECESSARY]);
        self
    }

    pub fn with_related(mut self, related: Option<Vec<DiagnosticRelatedInformation>>) -> Self {
        self.0.related_information = related;
        self
    }
}

impl Finding {
    fn name(&self) -> &str {
        match &self.0.code {
            Some(NumberOrString::String(name)) => name,
            _ => unreachable!("every constructor names its check"),
        }
    }

    fn at(&self) -> Point {
        position_to_point(self.0.range.start)
    }
}

impl std::ops::Deref for Finding {
    type Target = Diagnostic;
    fn deref(&self) -> &Diagnostic {
        &self.0
    }
}

/// The name of a finding of ours, core's or a plugin's; `None` for a
/// diagnostic another server made.
pub(super) fn finding_name(diagnostic: &Diagnostic) -> Option<&str> {
    let ours = diagnostic.source.as_deref()?.strip_prefix(SOURCE)?;
    match &diagnostic.code {
        Some(NumberOrString::String(name)) if ours.is_empty() || ours.starts_with('/') => Some(name),
        _ => None,
    }
}

/// The core check a diagnostic came from; `None` for a plugin's.
pub(super) fn check_of(diagnostic: &Diagnostic) -> Option<Check> {
    finding_name(diagnostic).and_then(Check::named)
}

/// The findings a person is shown, for every language: the last step of
/// `collect_diagnostics` and `pack_diagnostics`, so the editor and `--check`
/// leave out the same ones. `every_check` is what the file's language finds
/// with all of its checks on, asked only where an ignore hid nothing.
pub(super) fn reported(
    analysis: &FileAnalysis,
    module_index: &ModuleIndex,
    findings: Vec<Finding>,
    every_check: impl FnOnce() -> Vec<Finding>,
) -> Vec<Diagnostic> {
    let mut shown = in_readable_text(analysis, findings);
    if !analysis.ignores.is_empty() {
        let mut spent = HashSet::new();
        shown.retain(|f| !hidden(analysis, f, &mut spent));
        let mut about = misread_ignores(analysis);
        about.extend(leftover_ignores(analysis, module_index, &spent, every_check));
        about.retain(|f| !hidden(analysis, f, &mut spent));
        shown.extend(about);
    }
    shown.into_iter().map(|f| f.0).collect()
}

/// `findings` without those that start in text the parser could not read.
/// What the build salvages there resolves and navigates, but a name it fails
/// to resolve says the text is broken, not that the name is wrong
/// (`docs/adr/error-recovery.md`).
fn in_readable_text(analysis: &FileAnalysis, mut findings: Vec<Finding>) -> Vec<Finding> {
    findings.retain(|f| {
        let readable = !analysis.unreadable_at(f.at());
        if !readable {
            crate::util::ghost_stats::count("diag.in_unreadable_text");
        }
        readable
    });
    findings
}

/// Whether an ignore comment hides `f`; every ignore that does is `spent`
/// for that name.
fn hidden<'a>(analysis: &'a FileAnalysis, f: &Finding, spent: &mut HashSet<(Point, &'a str)>) -> bool {
    let mut hidden = false;
    for ignore in analysis.ignores.iter().filter(|i| i.covers(f.at())) {
        for n in ignore.names.iter().filter(|n| n.name == f.name()) {
            spent.insert((n.span.start, &n.name));
            hidden = true;
        }
    }
    hidden
}

/// What an ignore may name. A plugin's checks are known only by what they
/// found in this file. TODO(plugin-check-names): read the names plugins list
/// in `checks()` once that manifest is on main.
fn is_check(analysis: &FileAnalysis, name: &str) -> bool {
    Check::named(name).is_some() || analysis.plugin.diagnostics.iter().any(|d| d.code == name)
}

/// `bad-ignore`: an ignore that can hide nothing as written.
fn misread_ignores(analysis: &FileAnalysis) -> Vec<Finding> {
    let mut out = Vec::new();
    for ignore in &analysis.ignores {
        let bad = |span, message: String| Finding::new(Check::BadIgnore, span, DiagnosticSeverity::WARNING, message);
        let word = match ignore.covers {
            IgnoreCover::Spans(_) => "ignore",
            IgnoreCover::File | IgnoreCover::FileTooLate => "ignore-file",
        };
        if ignore.names.is_empty() {
            out.push(bad(ignore.span, format!("say which check to ignore: `perl-lsp: {word}(check-name)`")));
        }
        if ignore.covers == IgnoreCover::FileTooLate {
            out.push(bad(ignore.span, "`ignore-file` hides nothing here; it goes above the first statement".into()));
        }
        for n in ignore.names.iter().filter(|n| !is_check(analysis, &n.name)) {
            let meant = match nearest_check(&n.name) {
                Some(near) => format!("; did you mean `{}`?", near.name()),
                None => String::new(),
            };
            out.push(bad(n.span, format!("no check is called `{}`{meant}", n.name)));
        }
    }
    out
}

/// `unused-ignore`: a name whose check finds nothing in the text its ignore
/// covers. Said only where it would hold on any machine: not when the check
/// is merely off, nor when a module the file uses was not found, since the
/// finding may be missing for want of it.
fn leftover_ignores(
    analysis: &FileAnalysis,
    module_index: &ModuleIndex,
    spent: &HashSet<(Point, &str)>,
    every_check: impl FnOnce() -> Vec<Finding>,
) -> Vec<Finding> {
    let unspent: Vec<_> = analysis
        .ignores
        .iter()
        .filter(|i| i.covers != IgnoreCover::FileTooLate)
        .flat_map(|i| i.names.iter().map(move |n| (i, n)))
        .filter(|(_, n)| is_check(analysis, &n.name) && !spent.contains(&(n.span.start, n.name.as_str())))
        // An ignore about ignores is judged by nothing.
        .filter(|(_, n)| !matches!(Check::named(&n.name), Some(Check::UnusedIgnore | Check::BadIgnore)))
        .collect();
    let missing = || {
        let used = analysis.used_identities();
        used.iter().any(|m| module_index.visible_def_candidates(m, crate::model::file_analysis::Acquire::Land).is_empty())
    };
    if unspent.is_empty() || missing() {
        return Vec::new();
    }
    let all = in_readable_text(analysis, every_check());
    unspent
        .into_iter()
        .filter(|(i, n)| !all.iter().any(|f| f.name() == n.name && i.covers(f.at())))
        .map(|(i, n)| {
            let place = if i.covers == IgnoreCover::File { "this file" } else { "this statement" };
            let message = format!("nothing to ignore here: {place} has no `{}`", n.name);
            Finding::new(Check::UnusedIgnore, n.span, DiagnosticSeverity::HINT, message).unnecessary()
        })
        .collect()
}

/// The check whose name `written` is a slip of: at most a third of its
/// letters differ.
fn nearest_check(written: &str) -> Option<Check> {
    Check::ALL
        .iter()
        .map(|c| (letters_apart(written, c.name()), *c))
        .min_by_key(|(apart, _)| *apart)
        .filter(|(apart, c)| apart * 3 <= c.name().len())
        .map(|(_, c)| c)
}

/// Letters to add, drop or change to turn `a` into `b`.
fn letters_apart(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = std::mem::replace(&mut row[0], i + 1);
        for (j, cb) in b.iter().enumerate() {
            let changed = diagonal + usize::from(ca != *cb);
            diagonal = row[j + 1];
            row[j + 1] = changed.min(diagonal + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}
