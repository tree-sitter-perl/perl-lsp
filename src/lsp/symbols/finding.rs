//! A finding: what a check has to say, before the file is asked whether to
//! show it.

use super::*;
use crate::model::checks::Check;
use crate::model::file_analysis::PluginDiagnostic;

/// One finding. Its diagnostic is private: a finding is made only from a
/// [`Check`] or a plugin's own diagnostic, and becomes a protocol diagnostic
/// only through [`reported`], so no check can skip either.
#[derive(Debug, Clone)]
pub struct Finding(Diagnostic);

impl Finding {
    pub fn new(check: Check, span: Span, severity: DiagnosticSeverity, message: impl Into<String>) -> Self {
        Finding(Diagnostic {
            range: span_to_range(span),
            severity: Some(severity),
            code: Some(NumberOrString::String(check.name().into())),
            source: Some("perl-lsp".into()),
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
            source: Some(format!("perl-lsp/{}", pd.plugin_id)),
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

impl std::ops::Deref for Finding {
    type Target = Diagnostic;
    fn deref(&self) -> &Diagnostic {
        &self.0
    }
}

/// The findings a person is shown, for every language.
///
/// One that starts in text the parser could not read is left out: what the
/// build salvages there resolves and navigates, but a name it fails to
/// resolve says the text is broken, not that the name is wrong
/// (`docs/adr/error-recovery.md`).
pub(super) fn reported(analysis: &FileAnalysis, mut findings: Vec<Finding>) -> Vec<Diagnostic> {
    findings.retain(|f| {
        let readable = !analysis.unreadable_at(position_to_point(f.range.start));
        if !readable {
            crate::util::ghost_stats::count("diag.in_unreadable_text");
        }
        readable
    });
    findings.into_iter().map(|f| f.0).collect()
}

/// The core check a diagnostic came from; `None` for a plugin's.
pub(super) fn check_of(diagnostic: &Diagnostic) -> Option<Check> {
    match &diagnostic.code {
        Some(NumberOrString::String(name)) => Check::named(name),
        _ => None,
    }
}
