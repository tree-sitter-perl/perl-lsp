//! What a plugin's check asks about a file: where its pattern matched, and
//! the answers, read when warnings are shown and the whole project is loaded
//! (`docs/adr/checks-declare-inputs.md`). A plugin is handed plain words, so
//! it never holds a type.

use super::*;
use crate::solver::value::questions::verdicts::{IsA, Undefness};

/// A question a plugin's check asks about a captured expression.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    /// Whether it is undef.
    Undef,
    /// Whether it is an object of each of these classes.
    Isa(Vec<String>),
    /// The strings it may be.
    Strs,
    /// Whether the code there can run.
    Runs,
}

/// One match of the pattern a plugin's check is on.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckSite {
    pub plugin_id: String,
    pub check: String,
    /// The captures the check asks about; one that matched nothing is left
    /// out.
    pub asked: Vec<AskedCapture>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AskedCapture {
    pub name: String,
    /// The capture repeats in its pattern, so a plugin reads a list.
    pub repeats: bool,
    pub at: Vec<Span>,
}

/// The answers about one captured expression. A question that was not asked
/// has no key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Answers {
    pub span: Span,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undef: Option<UndefAnswer>,
    /// By the class asked about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isa: Option<std::collections::BTreeMap<String, IsaAnswer>>,
    /// Empty where not every string it may be is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strs: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runs: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UndefAnswer {
    Yes,
    /// Some path leaves it undef.
    Maybe,
    /// It was read from a place nothing shows was filled, such as a hash key.
    Unproven,
    No,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IsaAnswer {
    Yes,
    No,
    /// Some value it may be is one, or it may be undef, or a parent class was
    /// not found, or a subclass may be one.
    Unknown,
}

/// What the plugins have to say about a file, their gates decided.
pub struct PluginFindings<'a> {
    /// Found when the file was built.
    pub settled: Vec<&'a PluginDiagnostic>,
    /// Matches a plugin's check decides from the answers.
    pub sites: Vec<&'a CheckSite>,
}

impl FileAnalysis {
    /// What this file's plugins found, and what they have yet to ask: at the
    /// build, and in each pattern whose gate holds under `module_index`.
    pub fn plugin_findings(&self, module_index: Option<&dyn CrossFileLookup>) -> PluginFindings<'_> {
        let mut found = PluginFindings {
            settled: self.plugin.diagnostics.iter().collect(),
            sites: self.plugin.check_sites.iter().collect(),
        };
        let gated = &self.plugin.gated_emissions;
        if gated.iter().any(|em| !em.diagnostics.is_empty() || !em.check_sites.is_empty()) {
            let holds = self.gate_verdicts(module_index);
            for (em, _) in gated.iter().zip(holds).filter(|(_, v)| v.fires()) {
                found.settled.extend(&em.diagnostics);
                found.sites.extend(&em.check_sites);
            }
        }
        found
    }

    /// The answers to `asks` about the expression at `span`.
    pub fn answers(&self, span: Span, asks: &[Ask], module_index: Option<&dyn CrossFileLookup>) -> Answers {
        let mut answers = Answers { span, undef: None, isa: None, strs: None, runs: None };
        if asks.is_empty() {
            return answers;
        }
        let value = self.expr_top(span, module_index);
        for ask in asks {
            match ask {
                Ask::Undef => answers.undef = Some(value.as_ref().map_or(UndefAnswer::Unknown, |v| v.undefness().into())),
                Ask::Isa(classes) => {
                    let order = self.bag_context(module_index);
                    let of = |class: &String| {
                        value.as_ref().map_or(IsaAnswer::Unknown, |v| self.answer_to_isa(v, class, &order, module_index).into())
                    };
                    answers.isa = Some(classes.iter().map(|c| (c.clone(), of(c))).collect());
                }
                Ask::Strs => answers.strs = Some(value.as_ref().map_or_else(Vec::new, Top::texts)),
                Ask::Runs => answers.runs = Some(!value.as_ref().is_some_and(Top::is_never)),
            }
        }
        answers
    }
}

impl From<Undefness> for UndefAnswer {
    fn from(said: Undefness) -> Self {
        match said {
            Undefness::Undef => UndefAnswer::Yes,
            Undefness::MayBeUndef => UndefAnswer::Maybe,
            Undefness::MayBeMissing => UndefAnswer::Unproven,
            Undefness::Defined => UndefAnswer::No,
            Undefness::Unsaid => UndefAnswer::Unknown,
        }
    }
}

impl From<IsA> for IsaAnswer {
    fn from(said: IsA) -> Self {
        match said {
            IsA::Always => IsaAnswer::Yes,
            IsA::Never => IsaAnswer::No,
            IsA::Unsaid => IsaAnswer::Unknown,
        }
    }
}
