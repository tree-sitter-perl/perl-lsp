//! Semantic tokens and inlay hints.

use super::*;
use crate::model::file_analysis::{LabelPart, LabelTarget};

// ---- Semantic tokens ----

// Token type/modifier indices are defined in file_analysis.rs (TOK_*, MOD_*).

pub fn semantic_token_types() -> Vec<SemanticTokenType> {
    vec![
        SemanticTokenType::VARIABLE,       // 0: variables
        SemanticTokenType::PARAMETER,      // 1: sub parameters
        SemanticTokenType::FUNCTION,       // 2: function calls
        SemanticTokenType::METHOD,         // 3: method calls
        SemanticTokenType::MACRO,          // 4: framework DSL keywords
        SemanticTokenType::PROPERTY,       // 5: hash keys
        SemanticTokenType::NAMESPACE,      // 6: package/class names
        // No REGEXP: the TextMate `string.regexp` scope (with escape-sequence
        // highlighting) is left to shine through — see #63.
        SemanticTokenType::ENUM_MEMBER,    // 7: constants
        SemanticTokenType::KEYWORD,        // 8: $self/$class
    ]
}

pub fn semantic_token_modifiers() -> Vec<SemanticTokenModifier> {
    vec![
        SemanticTokenModifier::DECLARATION,      // 0
        SemanticTokenModifier::READONLY,         // 1
        SemanticTokenModifier::MODIFICATION,     // 2
        SemanticTokenModifier::DEFAULT_LIBRARY,  // 3
        SemanticTokenModifier::DEPRECATED,       // 4
        SemanticTokenModifier::STATIC,           // 5
        SemanticTokenModifier::new("scalar"),    // 6
        SemanticTokenModifier::new("array"),     // 7
        SemanticTokenModifier::new("hash"),      // 8
    ]
}

/// The inlay hints for `range` (`FileAnalysis::type_hints`). A label with a
/// piece that names something the editor can jump to goes out as parts,
/// each such piece carrying where it is declared; any other as its text.
pub fn inlay_hints(
    analysis: &FileAnalysis,
    origin: &crate::index::open_docs::FileKey,
    range: Range,
    module_index: Option<&dyn CrossFileLookup>,
) -> Vec<InlayHint> {
    let mut classes: HashMap<String, Option<Location>> = HashMap::new();
    let mut locate = |target: &LabelTarget| -> Option<Location> {
        match target {
            LabelTarget::Site(site) => Some(Location {
                uri: Url::from_file_path(&site.file).ok()?,
                range: span_to_range(site.span),
            }),
            LabelTarget::Class(_) | LabelTarget::Source { .. } => {
                let class = analysis.class_of_label(target, module_index)?;
                classes
                    .entry(class)
                    .or_insert_with_key(|class| {
                        let def = crate::index::resolve::class_definitions(analysis, origin, module_index, class).into_iter().next()?;
                        Some(Location { uri: def.to_url()?, range: span_to_range(def.span) })
                    })
                    .clone()
            }
        }
    };
    analysis
        .type_hints(position_to_point(range.start)..=position_to_point(range.end), module_index)
        .into_iter()
        .map(|h| {
            let mut parts: Vec<InlayHintLabelPart> = Vec::new();
            for p in h.label.parts() {
                let (text, location) = match p {
                    LabelPart::Text(text) => (text, None),
                    LabelPart::Named { text, target } => (text, locate(target)),
                };
                match parts.last_mut() {
                    // A piece that goes nowhere reads as the text around it.
                    Some(last) if last.location.is_none() && location.is_none() => last.value.push_str(text),
                    _ => parts.push(InlayHintLabelPart { value: text.clone(), location, ..Default::default() }),
                }
            }
            let label = if parts.iter().any(|p| p.location.is_some()) {
                InlayHintLabel::LabelParts(parts)
            } else {
                InlayHintLabel::String(h.label.to_string())
            };
            InlayHint {
                position: point_to_position(h.at),
                label,
                kind: Some(InlayHintKind::TYPE),
                text_edits: None,
                tooltip: None,
                padding_left: Some(true),
                padding_right: None,
                data: None,
            }
        })
        .collect()
}

pub fn semantic_tokens(
    analysis: &FileAnalysis,
    module_index: Option<&dyn crate::model::file_analysis::CrossFileLookup>,
) -> Vec<SemanticToken> {
    let tokens = analysis.semantic_tokens(module_index);

    let mut result = Vec::new();
    let mut prev_line: u32 = 0;
    let mut prev_start: u32 = 0;

    for t in &tokens {
        let line = t.span.start.row as u32;
        let start = t.span.start.column as u32;
        let length = if t.span.start.row == t.span.end.row {
            (t.span.end.column as u32).saturating_sub(start).max(1)
        } else {
            1
        };

        let delta_line = line - prev_line;
        let delta_start = if delta_line == 0 {
            start.saturating_sub(prev_start)
        } else {
            start
        };

        result.push(SemanticToken {
            delta_line,
            delta_start,
            length,
            token_type: t.token_type,
            token_modifiers_bitset: t.modifiers,
        });

        prev_line = line;
        prev_start = start;
    }

    result
}
