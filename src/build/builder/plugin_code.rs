//! The code plugins write about a file: collected as the build meets it, one
//! sub a text, and analysed once by this same builder (`PluginCode`).

use std::collections::HashMap;

use crate::model::file_analysis::{PluginCode, SymbolId};
use crate::build::plugin;
use crate::cst::NodeExt;
use tree_sitter::Node;
use crate::model::witnesses::Code;

/// The texts met so far. The same text is one sub, however many facts say it.
#[derive(Default)]
pub(super) struct CodeTexts {
    texts: Vec<String>,
    numbered: HashMap<String, u32>,
}

/// The sub text `n` is the body of.
fn sub_named(n: usize) -> String {
    format!("_plugin_code_{n}")
}

/// `texts` as a file: a sub each, a closing brace on its own line so that a
/// text ending in a comment closes too.
fn source_of(texts: &[String]) -> String {
    texts.iter().enumerate().map(|(n, t)| format!("sub {} {{ {t}\n}}\n", sub_named(n))).collect()
}

/// Whether `text` is the whole body of a sub: read without a syntax error,
/// closing nothing it did not open.
pub(crate) fn reads_as_sub_body(text: &str) -> bool {
    let source = source_of(&[text.to_string()]);
    super::with_fragment_parser(|p| p.parse(&source, None)).is_some_and(|tree| {
        let root = tree.root_node();
        !text.trim().is_empty() && !root.has_error() && !closed_for_it(root) && root.elements().count() == 1
    })
}

/// Did the grammar close a bracket the text leaves open? It does so with a
/// token of no width, and calls the tree clean.
fn closed_for_it(node: Node<'_>) -> bool {
    let mut cursor = node.walk();
    let closes = node.child_count() == 0 && node.byte_range().is_empty() && !node.is_named();
    closes || node.children(&mut cursor).any(closed_for_it)
}

impl CodeTexts {
    /// The value `text` gives the call that asks, as a method of `method_of`
    /// where it states one.
    pub(super) fn value(&mut self, code: &plugin::Code, method_of: Option<&str>) -> Code {
        let text = code.text();
        let next = self.texts.len() as u32;
        let n = *self.numbered.entry(text.to_string()).or_insert(next);
        if n == next {
            self.texts.push(text.to_string());
        }
        Code { text: n, method_of: method_of.map(str::to_string) }
    }

    pub(super) fn analysed(self) -> PluginCode {
        if self.texts.is_empty() {
            return PluginCode::default();
        }
        let source = source_of(&self.texts);
        let Some(tree) = super::with_fragment_parser(|p| p.parse(&source, None)) else { return PluginCode::default() };
        let fa = super::build_with_plugins(&tree, source.as_bytes(), std::sync::Arc::new(plugin::PluginRegistry::new()));
        let subs: Vec<SymbolId> = (0..self.texts.len()).filter_map(|n| fa.symbols().named(&sub_named(n)).next().map(|s| s.id)).collect();
        debug_assert_eq!(subs.len(), self.texts.len(), "each text is a sub: {source}");
        PluginCode::new(fa, subs)
    }
}
