//! Sub documentation capture: preceding POD/comment extraction and the
//! tail-POD post-pass (`=head2`/`=item` sections trailing the code).

use super::*;

impl<'a> Builder<'a> {
    /// Extract POD or comment documentation immediately preceding a sub node.
    /// Walks prev_sibling chain (tree-sitter CST traversal stays in builder).
    pub(super) fn extract_preceding_doc(&self, sub_node: Node<'a>, sub_name: &str) -> Option<String> {
        let source_str = std::str::from_utf8(self.source).ok()?;
        let mut prev = self.syntax.prev_sibling(sub_node);
        let mut comment_lines: Vec<String> = Vec::new();

        while let Some(node) = prev {
            match node.kind_of() {
                Kind::Pod => {
                    let text = &source_str[node.byte_range()];
                    // Try to extract just the section for this sub (=head2 or =item)
                    // extract_head2_section/extract_item_section return rendered markdown
                    if let Some(md) = crate::build::pod::extract_head2_section(sub_name, text) {
                        if !md.is_empty() {
                            return Some(md);
                        }
                    }
                    if let Some(md) = crate::build::pod::extract_item_section(sub_name, text) {
                        if !md.is_empty() {
                            return Some(md);
                        }
                    }
                    // Fallback: convert entire POD block (e.g. single-section pod)
                    let md = crate::build::pod::pod_to_markdown(text);
                    if !md.is_empty() {
                        return Some(md);
                    }
                    break;
                }
                Kind::Comment => {
                    let text = source_str[node.byte_range()].trim();
                    let stripped = text.strip_prefix('#').unwrap_or(text).trim();
                    if !stripped.is_empty() {
                        comment_lines.push(stripped.to_string());
                    }
                }
                _ => break, // hit code, stop
            }
            prev = self.syntax.prev_sibling(node);
        }

        if !comment_lines.is_empty() {
            comment_lines.reverse(); // collected bottom-up
            return Some(comment_lines.join("\n"));
        }

        None
    }

    /// Post-pass: for subs with no preceding doc, scan collected pod_texts
    /// for a =head2 section matching the sub name (tail POD style).
    pub(super) fn resolve_tail_pod_docs(&mut self) {
        if self.pod_texts.is_empty() {
            return;
        }
        // Totals rather than a line per file — see `build.fold_iterations`.
        if crate::util::ghost_stats::enabled() {
            let nsubs = self.symbols.iter().filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method)).count();
            let podbytes: usize = self.pod_texts.iter().map(|(_, p)| p.len()).sum();
            crate::util::ghost_stats::count_by("build.tail_pod_subs", nsubs as u64);
            crate::util::ghost_stats::count_by("build.tail_pod_texts", self.pod_texts.len() as u64);
            crate::util::ghost_stats::count_by("build.tail_pod_bytes", podbytes as u64);
        }
        // One name → doc map across every POD block. Within a block `=head2`
        // wins over `=item`; across blocks the earlier `pod_text` wins
        // (`or_insert`), so a sub resolves to the first matching section in
        // source order.
        let mut sections: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for (_, pod_text) in &self.pod_texts {
            for (name, md) in crate::build::pod::extract_sub_doc_sections(pod_text) {
                sections.entry(name).or_insert(md);
            }
        }
        if sections.is_empty() {
            return;
        }
        for sym in &mut self.symbols {
            if !matches!(sym.kind, SymKind::Sub | SymKind::Method) {
                continue;
            }
            if let SymbolDetail::Sub { ref mut doc, .. } = sym.detail {
                if doc.is_some() {
                    continue; // already has preceding doc
                }
                if let Some(md) = sections.get(&sym.name) {
                    *doc = Some(md.clone());
                }
            }
        }
    }

    /// A key a sub's own POD section lists (`=item priority` under
    /// `=head2 enqueue`) is declared at the item, owned by that sub. A
    /// section counts only under the name of a sub the file declares.
    ///
    /// A list alone does not say which side its keys are on, what the sub
    /// takes or what it gives back, so its keys are `Documented`: read at a
    /// key either side writes, never offered. A list is the sub's input
    /// when one of its keys is: the section's own code passes it to the
    /// sub, or the sub's code already declares it among its input. The
    /// whole list then takes that key's slot. A key two lists of the
    /// section both name says nothing about either.
    pub(super) fn mint_documented_keys(&mut self) {
        if self.pod_texts.is_empty() {
            return;
        }
        let mut minted: std::collections::HashSet<(String, HashKeyOwner)> = Default::default();
        let pods = std::mem::take(&mut self.pod_texts);
        for (start_row, pod_text) in &pods {
            for section in crate::build::pod::extract_key_sections(pod_text) {
                let owners: Vec<Option<String>> = self.symbols.iter()
                    .filter(|s| matches!(s.detail, SymbolDetail::Sub { .. }) && s.name == section.sub_name)
                    .map(|s| s.package.clone())
                    .collect();
                let mut named = std::collections::HashMap::<&str, usize>::new();
                for list in &section.lists {
                    for k in list.iter().map(|k| k.key.as_str()).collect::<std::collections::HashSet<_>>() {
                        *named.entry(k).or_default() += 1;
                    }
                }
                let telling = |k: &crate::build::pod::KeyDoc| named.get(k.key.as_str()) == Some(&1);
                for package in owners {
                    let input = HashKeyOwner::named_input(package.clone(), section.sub_name.clone());
                    let params = self.local_params_of(&input);
                    let shown = example_key_slots(&section.examples, &section.sub_name, params.as_deref());
                    let declared = self.declared_input_slots(&input);
                    for list in &section.lists {
                        let slot = list.iter().filter(|k| telling(k)).find_map(|k| shown.get(&k.key))
                            .or_else(|| list.iter().filter(|k| telling(k)).find_map(|k| declared.get(&k.key)));
                        let owner = match slot {
                            Some(slot) => input.clone().with_slot(*slot),
                            None => HashKeyOwner::Documented {
                                package: package.clone().map(String::into_boxed_str),
                                name: section.sub_name.as_str().into(),
                            },
                        };
                        for key in list {
                            if !minted.insert((key.key.clone(), owner.clone())) {
                                continue;
                            }
                            let row = start_row + key.row;
                            let span = Span {
                                start: Point { row, column: key.cols.0 },
                                end: Point { row, column: key.cols.1 },
                            };
                            let detail = SymbolDetail::HashKeyDef { owner: owner.clone(), is_dynamic: false };
                            let id = self.add_symbol_in_scope(
                                ScopeId(0), key.key.clone(), SymKind::HashKeyDef, span, span, detail,
                                Namespace::Language, package.clone(),
                            );
                            let p = self.presentation_mut(id);
                            p.hide_in_outline = true;
                            p.doc = Some(key.markdown.clone());
                        }
                    }
                }
            }
        }
        self.pod_texts = pods;
    }

    /// The keys the file's code declares among `input`'s callable's
    /// input, each at its slot.
    fn declared_input_slots(&self, input: &HashKeyOwner) -> std::collections::HashMap<String, crate::model::file_analysis::InputSlot> {
        self.symbols
            .iter()
            .filter_map(|s| match &s.detail {
                SymbolDetail::HashKeyDef { owner, .. } if owner.clone().with_slot(Default::default()) == *input => {
                    Some((s.name.clone(), owner.input_slot()?))
                }
                _ => None,
            })
            .collect()
    }
}

/// The keys `examples` passes to calls of `sub_name`, each at the slot of
/// the callee's input a real call there would bind it to.
fn example_key_slots(
    examples: &str,
    sub_name: &str,
    params: Option<&[crate::model::file_analysis::ParamInfo]>,
) -> std::collections::HashMap<String, crate::model::file_analysis::InputSlot> {
    let mut out = std::collections::HashMap::new();
    if !examples.contains(sub_name) {
        return out;
    }
    let Some(tree) = super::with_fragment_parser(|p| p.parse(examples, None)) else { return out };
    let src = examples.as_bytes();
    let mut calls = Vec::new();
    calls_named(tree.root_node(), src, sub_name, &mut calls);
    for call in calls {
        let Some(args) = call.field(Field::Arguments) else { continue };
        let elements = if crate::cst::is_list_literal(args) { crate::cst::list_elements(args) } else { vec![args] };
        // A method call's receiver fills the first parameter (`$_[0]`).
        let receiver = call.is(Kind::MethodCallExpression).then_some(crate::model::conventions::PERL_SPELLINGS.receiver);
        for group in super::extract::arg_key_groups(&elements, params, receiver) {
            let slot = group.slot.unwrap_or_default();
            for (key, _) in group.pairs {
                if let Some((text, false)) = super::extract::key_text(key, src) {
                    out.entry(text).or_insert(slot);
                }
            }
        }
    }
    out
}

/// Every call of `name` at or under `node`.
fn calls_named<'t>(node: Node<'t>, src: &[u8], name: &str, out: &mut Vec<Node<'t>>) {
    if crate::cst::extract_call_name(node, src).as_deref() == Some(name) {
        out.push(node);
    }
    for child in node.elements() {
        calls_named(child, src, name, out);
    }
}
