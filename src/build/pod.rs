//! POD → Markdown converter using tree-sitter-pod.
//!
//! Sub-parses POD text with tree-sitter-pod to get a proper AST,
//! then walks the tree to render markdown. Handles nested lists,
//! data regions, multi-angle-bracket formatting, and proper inline nesting.

use crate::util::text::truncate_on_char_boundary;
use crate::cst::pod::{Field, Kind};
use crate::cst::NodeExt;
use tree_sitter::{Node, Parser};

/// Max bytes of rendered markdown a single POD block contributes to hover.
const POD_MARKDOWN_CAP: usize = 2000;

/// Convert raw POD text to markdown, capped at `POD_MARKDOWN_CAP` bytes.
pub fn pod_to_markdown(pod_text: &str) -> String {
    let tree = match parse_pod(pod_text) {
        Some(t) => t,
        None => return String::new(),
    };
    let mut out = String::new();
    render_children(tree.root_node(), pod_text.as_bytes(), &mut out);

    truncate_on_char_boundary(out.trim_end(), POD_MARKDOWN_CAP).to_string()
}

/// Extract a =head2 section for a given sub name from a POD block.
pub fn extract_head2_section(sub_name: &str, pod_text: &str) -> Option<String> {
    let tree = parse_pod(pod_text)?;
    let bytes = pod_text.as_bytes();
    let root = tree.root_node();

    let mut collecting = false;
    let mut section = String::new();

    for i in 0..root.named_child_count() {
        let child = root.named_child(i)?;
        if child.is(Kind::CommandParagraph) {
            let cmd = get_command_name(&child, bytes);
            if cmd == "=head2" {
                if collecting {
                    break; // next =head2 ends the section
                }
                let content = get_content_text(&child, bytes);
                let head_name = content.split(|c: char| c == '(' || c.is_whitespace()).next().unwrap_or("");
                if head_name == sub_name {
                    collecting = true;
                    continue; // don't include the =head2 line itself
                }
            } else if collecting && (cmd == "=head1" || cmd == "=cut") {
                break;
            }
        }
        if collecting {
            render_node(child, bytes, &mut section);
        }
    }

    let result = section.trim().to_string();
    if result.is_empty() { None } else { Some(result) }
}

/// Extract documentation for a sub from =item blocks within =over/=back.
pub fn extract_item_section(sub_name: &str, pod_text: &str) -> Option<String> {
    let tree = parse_pod(pod_text)?;
    let bytes = pod_text.as_bytes();
    let root = tree.root_node();

    let mut collecting = false;
    let mut section = String::new();

    for i in 0..root.named_child_count() {
        let child = root.named_child(i)?;
        if child.is(Kind::CommandParagraph) {
            let cmd = get_command_name(&child, bytes);
            if cmd == "=item" {
                if collecting {
                    break; // next =item ends the section
                }
                let content = get_content_text(&child, bytes);
                if let Some(name) = extract_item_method_name(&content) {
                    if name == sub_name {
                        collecting = true;
                        continue;
                    }
                }
            } else if collecting && (cmd == "=back" || cmd == "=head1" || cmd == "=head2" || cmd == "=cut") {
                break;
            }
        }
        if collecting {
            render_node(child, bytes, &mut section);
        }
    }

    let result = section.trim().to_string();
    if result.is_empty() { None } else { Some(result) }
}

/// Extract every `=item` entry from a `perlfunc.pod`-shaped document,
/// keyed by the first whitespace-delimited token of the item line
/// (the builtin name). Body of each entry is rendered through the
/// same markdown pipeline as `pod_to_markdown`, so nested
/// `interior_sequence` (C<>/B<>/L<>/etc.) and verbatim paragraphs
/// land as proper markdown.
///
/// First entry wins: `perlfunc.pod` sometimes lists the same builtin
/// twice (`=item pos EXPR` then `=item pos`); the canonical body
/// lives under the first one.
pub fn extract_perlfunc_items(pod_text: &str) -> std::collections::HashMap<String, String> {
    let mut out: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let tree = match parse_pod(pod_text) {
        Some(t) => t,
        None => return out,
    };
    let bytes = pod_text.as_bytes();
    let root = tree.root_node();

    // Walk siblings: when we hit `=item <name> ...`, collect until
    // the next `=item`/`=back`/`=head*`/`=cut` and flush. Plain /
    // verbatim / formatted children get rendered into `body` via the
    // existing render_node machinery.
    let mut current: Option<(String, String)> = None;

    let flush = |out: &mut std::collections::HashMap<String, String>, sec: Option<(String, String)>| {
        if let Some((name, body)) = sec {
            out.entry(name).or_insert_with(|| body.trim().to_string());
        }
    };

    for i in 0..root.named_child_count() {
        let child = match root.named_child(i) {
            Some(c) => c,
            None => continue,
        };
        if child.is(Kind::CommandParagraph) {
            let cmd = get_command_name(&child, bytes);
            if cmd == "=item" {
                flush(&mut out, current.take());
                let content = get_content_text(&child, bytes);
                if let Some(name) = perlfunc_item_name(&content) {
                    current = Some((name, String::new()));
                }
                continue;
            }
            if cmd == "=back" || cmd == "=head1" || cmd == "=head2" || cmd == "=head3" || cmd == "=cut" {
                flush(&mut out, current.take());
                continue;
            }
        }
        if let Some((_, body)) = current.as_mut() {
            render_node(child, bytes, body);
        }
    }
    flush(&mut out, current.take());
    out
}

/// Extract a doc section for every documented sub name in a POD block —
/// both `=head2 name` sections and `=item name` entries — into one
/// `name → markdown` map in a single parse + linear walk. `=head2` wins over
/// `=item` for the same name. The batched companion to `extract_head2_section`
/// / `extract_item_section`: for callers that want every sub's doc at once
/// rather than one block-parse per sub.
pub fn extract_sub_doc_sections(pod_text: &str) -> std::collections::HashMap<String, String> {
    let mut out: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let tree = match parse_pod(pod_text) {
        Some(t) => t,
        None => return out,
    };
    let bytes = pod_text.as_bytes();
    let root = tree.root_node();

    // `current` is the section currently being collected, tagged by whether it
    // came from a `=head2` (priority) or an `=item`. We flush on the next
    // boundary command. A `=head2`-sourced section overwrites a prior
    // `=item`-sourced one for the same name; never the reverse.
    #[derive(Clone, Copy, PartialEq)]
    enum Src { Head2, Item }
    let mut current: Option<(String, Src, String)> = None;

    let flush = |out: &mut std::collections::HashMap<String, String>,
                 sec: Option<(String, Src, String)>| {
        if let Some((name, src, body)) = sec {
            let body = body.trim().to_string();
            if body.is_empty() {
                return;
            }
            match (src, out.get(&name)) {
                // head2 always wins; item only fills a gap.
                (Src::Head2, _) => { out.insert(name, body); }
                (Src::Item, None) => { out.insert(name, body); }
                (Src::Item, Some(_)) => {}
            }
        }
    };

    for i in 0..root.named_child_count() {
        let child = match root.named_child(i) {
            Some(c) => c,
            None => continue,
        };
        if child.is(Kind::CommandParagraph) {
            let cmd = get_command_name(&child, bytes);
            if cmd == "=head2" {
                flush(&mut out, current.take());
                let content = get_content_text(&child, bytes);
                let head_name = content
                    .split(|c: char| c == '(' || c.is_whitespace())
                    .next()
                    .unwrap_or("");
                if !head_name.is_empty() {
                    current = Some((head_name.to_string(), Src::Head2, String::new()));
                }
                continue;
            }
            if cmd == "=item" {
                flush(&mut out, current.take());
                let content = get_content_text(&child, bytes);
                if let Some(name) = extract_item_method_name(&content) {
                    current = Some((name.to_string(), Src::Item, String::new()));
                }
                continue;
            }
            if cmd == "=back" || cmd == "=head1" || cmd == "=head3" || cmd == "=cut" {
                flush(&mut out, current.take());
                continue;
            }
        }
        if let Some((_, _, body)) = current.as_mut() {
            render_node(child, bytes, body);
        }
    }
    flush(&mut out, current.take());
    out
}

/// One `=item KEY` of a key list: the documentation of one key.
pub struct KeyDoc {
    pub key: String,
    pub markdown: String,
    /// The key's row within the POD text, and its columns on that row.
    pub row: usize,
    pub cols: (usize, usize),
}

/// A `=head2 SUB` section's key lists. Each list is kept apart: a
/// section may list what the sub takes and what it gives back one after
/// the other (`These options…`, `These fields…`).
pub struct KeySection {
    pub sub_name: String,
    /// Each outermost `=over` list that names at least one key.
    pub lists: Vec<Vec<KeyDoc>>,
    /// The section's verbatim paragraphs outside its lists, joined: the
    /// code it shows, as Perl source.
    pub examples: String,
}

/// Every `=head2 SUB` section that lists keys: an `=item` of an
/// outermost list counts when it is one identifier and nothing else
/// (`=item priority`, `=item C<priority>`); a bullet, a number or a
/// sentence names no key.
pub fn extract_key_sections(pod_text: &str) -> Vec<KeySection> {
    let mut out: Vec<KeySection> = Vec::new();
    let Some(tree) = parse_pod(pod_text) else { return out };
    let bytes = pod_text.as_bytes();
    let root = tree.root_node();
    let mut section: Option<KeySection> = None;
    let mut list: Vec<KeyDoc> = Vec::new();
    let mut depth = 0usize;
    let mut current: Option<KeyDoc> = None;
    let flush_key = |list: &mut Vec<KeyDoc>, cur: Option<KeyDoc>| {
        if let Some(mut k) = cur {
            k.markdown = k.markdown.trim().to_string();
            if !k.markdown.is_empty() {
                list.push(k);
            }
        }
    };
    let flush_list = |section: &mut Option<KeySection>, list: &mut Vec<KeyDoc>| {
        let keys = std::mem::take(list);
        if let (Some(s), false) = (section.as_mut(), keys.is_empty()) {
            s.lists.push(keys);
        }
    };
    let flush_section = |out: &mut Vec<KeySection>, section: Option<KeySection>| {
        if let Some(s) = section.filter(|s| !s.lists.is_empty()) {
            out.push(s);
        }
    };
    for child in root.elements() {
        if child.is(Kind::CommandParagraph) {
            let cmd = get_command_name(&child, bytes);
            match cmd.as_str() {
                "=head1" | "=head2" | "=cut" => {
                    flush_key(&mut list, current.take());
                    flush_list(&mut section, &mut list);
                    flush_section(&mut out, section.take());
                    depth = 0;
                    section = (cmd == "=head2")
                        .then(|| get_content_text(&child, bytes))
                        .and_then(|c| c.split(|ch: char| ch == '(' || ch.is_whitespace()).next().map(str::to_string))
                        .filter(|n| !n.is_empty())
                        .map(|sub_name| KeySection { sub_name, lists: Vec::new(), examples: String::new() });
                    continue;
                }
                "=over" => {
                    depth += 1;
                    if depth == 1 { continue; }
                }
                "=back" => {
                    if depth == 1 {
                        flush_key(&mut list, current.take());
                        flush_list(&mut section, &mut list);
                    }
                    depth = depth.saturating_sub(1);
                    if depth == 0 { continue; }
                }
                "=item" if depth == 1 => {
                    flush_key(&mut list, current.take());
                    let content = get_content_text(&child, bytes);
                    let key = content.trim();
                    let key = key.strip_prefix("C<").and_then(|k| k.strip_suffix('>')).unwrap_or(key).trim();
                    let is_name = key.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                    if is_name && section.is_some() {
                        let row = child.start_position().row;
                        let line = pod_text.lines().nth(row).unwrap_or("");
                        if let Some(col) = line.find(key) {
                            current = Some(KeyDoc { key: key.to_string(), markdown: String::new(), row, cols: (col, col + key.len()) });
                        }
                    }
                    continue;
                }
                _ => {}
            }
        }
        if depth == 0 {
            if let (Some(s), true) = (section.as_mut(), child.is(Kind::VerbatimParagraph)) {
                if let Ok(text) = child.utf8_text(bytes) {
                    s.examples.push_str(text);
                    s.examples.push('\n');
                }
            }
        } else if let Some(k) = current.as_mut() {
            render_node(child, bytes, &mut k.markdown);
        }
    }
    flush_key(&mut list, current.take());
    flush_list(&mut section, &mut list);
    flush_section(&mut out, section);
    out
}

/// Identifier name from a `=item` line in `perlfunc.pod`. Each entry
/// looks like `=item NAME[ SIGNATURE]`; we take the first
/// whitespace-delimited token and validate it as a plausible builtin
/// (lowercase ASCII identifier). Rejects bullets (`*`), file-test
/// shorthands (`-X`), and other non-identifier =item content.
fn perlfunc_item_name(content: &str) -> Option<String> {
    let first = content.split_whitespace().next()?;
    let name = first.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
    if name.is_empty() { return None; }
    let mut chars = name.chars();
    let head = chars.next()?;
    if !head.is_ascii_lowercase() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c == '_' || c.is_ascii_digit()) {
        return None;
    }
    Some(name.to_string())
}

// ---- Parser ----

fn parse_pod(pod_text: &str) -> Option<tree_sitter::Tree> {
    let mut parser = Parser::new();
    parser.set_language(&ts_parser_pod::LANGUAGE.into()).ok()?;
    parser.parse(pod_text, None)
}

// ---- Rendering ----

fn render_children(node: Node, source: &[u8], out: &mut String) {
    let count = node.named_child_count();
    let mut i = 0;
    while i < count {
        if let Some(child) = node.named_child(i) {
            // Merge consecutive verbatim paragraphs into one code block
            if child.is(Kind::VerbatimParagraph) {
                out.push_str("```perl\n");
                render_verbatim_content(child, source, out);
                i += 1;
                while i < count {
                    if let Some(next) = node.named_child(i) {
                        if next.is(Kind::VerbatimParagraph) {
                            out.push('\n');
                            render_verbatim_content(next, source, out);
                            i += 1;
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                out.push_str("```\n\n");
                continue;
            }
            render_node(child, source, out);
            if out.len() > 2000 { return; }
        }
        i += 1;
    }
}

fn render_node(node: Node, source: &[u8], out: &mut String) {
    match node.kind_of() {
        Kind::CommandParagraph => render_command(node, source, out),
        Kind::PlainParagraph => render_plain(node, source, out),
        Kind::VerbatimParagraph => render_verbatim(node, source, out),
        Kind::BeginParagraph => render_begin(node, source, out),
        Kind::ForParagraph => render_for(node, source, out),
        Kind::CutParagraph => {} // skip
        _ => {}
    }
}

fn render_command(node: Node, source: &[u8], out: &mut String) {
    let cmd = get_command_name(&node, source);
    let content = get_content_text(&node, source);

    match cmd.as_str() {
        "=head1" => {
            out.push_str(&format!("### {}\n\n", render_inline_content(&node, source)));
        }
        "=head2" => {
            out.push_str(&format!("#### {}\n\n", render_inline_content(&node, source)));
        }
        "=head3" | "=head4" => {
            out.push_str(&format!("##### {}\n\n", render_inline_content(&node, source)));
        }
        "=over" => {} // list start — no output needed
        "=back" => {
            out.push('\n');
        }
        "=item" => {
            let rendered = render_inline_content(&node, source);
            if rendered.is_empty() || rendered == "*" {
                out.push_str("- ");
            } else if rendered.starts_with("* ") {
                out.push_str(&format!("- {}\n", &rendered[2..]));
            } else if let Some(rest) = strip_ordered_prefix(&rendered) {
                // Ordered list: =item 1. text → 1. text
                out.push_str(&format!("{}\n", rest));
            } else {
                out.push_str(&format!("- **{}**\n", rendered));
            }
        }
        "=pod" | "=encoding" => {} // skip
        _ => {} // unknown commands
    }
    let _ = content; // used via render_inline_content
}

fn render_plain(node: Node, source: &[u8], out: &mut String) {
    let text = render_inline_content(&node, source);
    if !text.is_empty() {
        out.push_str(&text);
        out.push('\n');
    }
    if !out.ends_with("\n\n") {
        out.push('\n');
    }
}

fn render_verbatim(node: Node, source: &[u8], out: &mut String) {
    out.push_str("```perl\n");
    render_verbatim_content(node, source, out);
    out.push_str("```\n\n");
}

/// Render verbatim paragraph content, stripping one level of indent.
fn render_verbatim_content(node: Node, source: &[u8], out: &mut String) {
    if let Ok(text) = node.utf8_text(source) {
        for line in text.lines() {
            if line.starts_with("    ") {
                out.push_str(&line[4..]);
            } else if line.starts_with('\t') {
                out.push_str(&line[1..]);
            } else {
                out.push_str(line);
            }
            out.push('\n');
        }
    }
}

fn render_begin(node: Node, source: &[u8], out: &mut String) {
    let format_name = node.field(Field::Format)
        .and_then(|n| n.utf8_text(source).ok())
        .unwrap_or("text");
    // Render data as fenced code block with format name
    for i in 0..node.named_child_count() {
        if let Some(child) = node.named_child(i) {
            if child.is(Kind::Data) {
                if let Ok(text) = child.utf8_text(source) {
                    let text = text.trim();
                    if !text.is_empty() {
                        out.push_str(&format!("```{}\n{}\n```\n\n", format_name, text));
                    }
                }
            }
        }
    }
}

fn render_for(node: Node, source: &[u8], out: &mut String) {
    let format_name = node.field(Field::Format)
        .and_then(|n| n.utf8_text(source).ok())
        .unwrap_or("text");
    let content = get_content_text(&node, source);
    if !content.is_empty() {
        out.push_str(&format!("```{}\n{}\n```\n\n", format_name, content));
    }
}

// ---- Inline content rendering ----

/// Render the content of a node, handling interior_sequence (B<>, C<>, etc.) recursively.
fn render_inline_content(node: &Node, source: &[u8]) -> String {
    // Find the content child node
    for i in 0..node.named_child_count() {
        if let Some(child) = node.named_child(i) {
            if child.is(Kind::Content) {
                return render_content_node(child, source);
            }
        }
    }
    String::new()
}

fn render_content_node(node: Node, source: &[u8]) -> String {
    // If the content node has no named children, it's plain text
    if node.named_child_count() == 0 {
        return node.utf8_text(source).unwrap_or("").to_string();
    }

    // Walk children, interleaving literal text and interior_sequence nodes
    let mut result = String::new();
    let content_start = node.start_byte();
    let content_end = node.end_byte();
    let mut pos = content_start;

    for i in 0..node.named_child_count() {
        if let Some(child) = node.named_child(i) {
            // Literal text before this child
            if child.start_byte() > pos {
                if let Ok(text) = std::str::from_utf8(&source[pos..child.start_byte()]) {
                    result.push_str(text);
                }
            }
            if child.is(Kind::InteriorSequence) {
                result.push_str(&render_interior_sequence(child, source));
            }
            pos = child.end_byte();
        }
    }
    // Trailing literal text
    if pos < content_end {
        if let Ok(text) = std::str::from_utf8(&source[pos..content_end]) {
            result.push_str(text);
        }
    }

    result
}

fn render_interior_sequence(node: Node, source: &[u8]) -> String {
    let letter = node.field(Field::Letter)
        .and_then(|n| n.utf8_text(source).ok())
        .unwrap_or("");

    // Get the content — may contain nested interior_sequences
    // Trim for multi-angle-bracket variants (C<< ... >> has extra spaces per POD spec)
    let content = node.named_children(&mut node.walk())
        .find(|c| c.is(Kind::Content))
        .map(|c| render_content_node(c, source).trim().to_string())
        .unwrap_or_default();

    match letter {
        "C" => format!("`{}`", content),
        "B" => format!("**{}**", content),
        "I" => format!("*{}*", content),
        "F" => format!("`{}`", content),
        "L" => {
            if let Some(idx) = content.find('|') {
                let text = &content[..idx];
                let url = &content[idx + 1..];
                if url.starts_with("http://") || url.starts_with("https://") {
                    format!("[{}]({})", text, url)
                } else {
                    // L<text|Module> or L<text|Module/section> — just show text
                    text.to_string()
                }
            } else if content.contains("://") {
                // Bare URL: L<http://example.com>
                format!("[{}]({})", content, content)
            } else if content.contains('/') {
                let parts: Vec<&str> = content.splitn(2, '/').collect();
                let section = parts[1].trim_matches('"');
                if parts[0].is_empty() {
                    // L</section> or L</"section"> — same-document section
                    // link; there's no module to name, just the section.
                    section.to_string()
                } else {
                    // L<Module/section> → Module (section)
                    format!("{} ({})", parts[0], section)
                }
            } else {
                // L<Module::Name> → link to metacpan
                format!("[{}](https://metacpan.org/pod/{})", content, content)
            }
        }
        "X" => String::new(), // index entry — invisible
        "Z" => String::new(), // zero-width — invisible
        "S" => content.replace(' ', "\u{00a0}"), // non-breaking spaces
        "E" => match content.as_str() {
            "lt" => "<".to_string(),
            "gt" => ">".to_string(),
            "sol" => "/".to_string(),
            "verbar" => "|".to_string(),
            _ => content,
        },
        _ => content,
    }
}

// ---- Helpers ----

fn get_command_name(node: &Node, source: &[u8]) -> String {
    node.field(Field::Command)
        .and_then(|n| n.utf8_text(source).ok())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn get_content_text(node: &Node, source: &[u8]) -> String {
    for i in 0..node.named_child_count() {
        if let Some(child) = node.named_child(i) {
            if child.is(Kind::Content) {
                return child.utf8_text(source).unwrap_or("").to_string();
            }
        }
    }
    String::new()
}

/// Check if text starts with an ordered list prefix like "1." or "2. ".
/// Returns the full "N. rest" string for markdown rendering.
fn strip_ordered_prefix(text: &str) -> Option<String> {
    let trimmed = text.trim_start();
    let dot_pos = trimmed.find('.')?;
    let prefix = &trimmed[..dot_pos];
    if prefix.chars().all(|c| c.is_ascii_digit()) && !prefix.is_empty() {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Extract method name from an =item content string.
/// Handles: `$obj->method(...)`, `Class->method(...)`, `C<method>`, `method(...)`, `method`
fn extract_item_method_name(item_rest: &str) -> Option<&str> {
    let s = item_rest.trim();
    // Strip C<...> wrapper
    let s = if s.starts_with("C<") {
        let inner = s.strip_prefix("C<")?.strip_suffix('>')?;
        inner.trim()
    } else if s.starts_with("C<<") {
        let inner = s.strip_prefix("C<<")?.strip_suffix(">>")?;
        inner.trim()
    } else {
        s
    };
    // Strip $obj-> or Class::Name-> prefix
    let s = if let Some(idx) = s.find("->") {
        &s[idx + 2..]
    } else {
        s
    };
    // Strip trailing (...) and whitespace
    let s = if let Some(idx) = s.find('(') {
        s[..idx].trim()
    } else {
        s.trim()
    };
    if s.is_empty() { None } else { Some(s) }
}

#[cfg(test)]
#[path = "pod_tests.rs"]
mod tests;
