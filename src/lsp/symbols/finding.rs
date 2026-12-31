//! A finding: what a check has to say, before the file is asked whether to
//! show it.

use super::*;
use crate::build::language_driver::LanguageRegistry;
use crate::build::plugin::{plugin_registry, PluginRegistry};
use crate::model::checks::Check;
use crate::model::file_analysis::{IgnoreCover, PluginDiagnostic};
use std::collections::HashSet;
use std::sync::Arc;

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

    pub fn of_plugin(pd: &PluginDiagnostic) -> Self {
        Finding(Diagnostic {
            range: span_to_range(pd.span),
            severity: Some(match pd.severity {
                LintSeverity::Error => DiagnosticSeverity::ERROR,
                LintSeverity::Warning => DiagnosticSeverity::WARNING,
                LintSeverity::Info => DiagnosticSeverity::INFORMATION,
                LintSeverity::Hint => DiagnosticSeverity::HINT,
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

    pub fn at_severity(mut self, severity: DiagnosticSeverity) -> Self {
        self.0.severity = Some(severity);
        self
    }

    /// A hint where it is not `sure`. A finding that is a hint already never
    /// asks.
    pub fn hint_unless(self, sure: impl FnOnce() -> bool) -> Self {
        match self.0.severity == Some(DiagnosticSeverity::HINT) || sure() {
            true => self,
            false => self.at_severity(DiagnosticSeverity::HINT),
        }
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

/// The core check a diagnostic came from; `None` for a plugin's, whose name
/// may be a core check's too.
pub(super) fn check_of(diagnostic: &Diagnostic) -> Option<Check> {
    let core = diagnostic.source.as_deref() == Some(SOURCE);
    finding_name(diagnostic).filter(|_| core).and_then(Check::named)
}

/// The findings a person is shown, for every language: the last step of
/// `collect_diagnostics`, so the editor and `--check` leave out the same ones. `found_by` is what the checks it is given
/// find, on or off, asked only about an ignore that hid nothing.
pub(super) fn reported(
    analysis: &FileAnalysis,
    module_index: &ModuleIndex,
    findings: Vec<Finding>,
    found_by: impl FnOnce(&[Check]) -> Vec<Finding>,
) -> Vec<Diagnostic> {
    let mut shown = in_readable_text(analysis, findings);
    if !analysis.ignores.is_empty() {
        let mut spent = HashSet::new();
        shown.retain(|f| !hidden(analysis, f, &mut spent));
        let mut about = misread_ignores(analysis);
        about.extend(leftover_ignores(analysis, module_index, &spent, found_by));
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

/// The plugins whose checks a file may be told about: those of the language
/// this process serves.
fn plugins() -> Arc<PluginRegistry> {
    plugin_registry(LanguageRegistry::served().id())
}

/// What an ignore may name: a check of ours, or one a plugin lists.
fn is_check(name: &str) -> bool {
    Check::named(name).is_some() || plugins().check_names().any(|n| n == name)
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
        for n in ignore.names.iter().filter(|n| !is_check(&n.name)) {
            let meant = match nearest_check(&n.name) {
                Some(near) => format!("; did you mean `{near}`?"),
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
    found_by: impl FnOnce(&[Check]) -> Vec<Finding>,
) -> Vec<Finding> {
    let unspent: Vec<_> = analysis
        .ignores
        .iter()
        .filter(|i| i.covers != IgnoreCover::FileTooLate)
        .flat_map(|i| i.names.iter().map(move |n| (i, n)))
        .filter(|(_, n)| !spent.contains(&(n.span.start, n.name.as_str())) && is_check(&n.name))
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
    let named: Vec<Check> = unspent.iter().filter_map(|(_, n)| Check::named(&n.name)).collect();
    let all = in_readable_text(analysis, found_by(&named));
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
fn nearest_check(written: &str) -> Option<String> {
    let plugins = plugins();
    Check::ALL
        .iter()
        .map(|c| c.name())
        .chain(plugins.check_names())
        .map(|name| (letters_apart(written, name), name))
        .min_by_key(|(apart, _)| *apart)
        .filter(|(apart, name)| apart * 3 <= name.len())
        .map(|(_, name)| name.to_string())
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
