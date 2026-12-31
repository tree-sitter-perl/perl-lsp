//! PHP's docblocks: the description, and what each tag says of the
//! declaration below it. What a tag or a docblock-only type name means is
//! data, `queries/php/docblock`.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::spelling::{documented, DEEPEST};
use crate::build::query_extract::{ArrayKeys, Claim, Doc, DocMember, DocNames, NamedAbove, WrittenType};
use crate::model::file_analysis::{Invocant, ParamInfo, ParamPass};
use crate::model::witnesses::StatedType;

/// What a tag says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TagRole {
    /// `T $x`: a parameter's type.
    Param,
    /// `T`: what the callable returns.
    Return,
    /// `T` or `T $x`: what a variable holds.
    Var,
    /// `T $x`: what a global the callable reads holds.
    Global,
    /// `static T name(T $x = 1) text`: a method of the class.
    Method,
    /// `T $x text`: a property of the class.
    Property,
    /// `T of Bound`: a name for a type the caller picks.
    Template,
    /// `Name = T`: a name for a type.
    Alias,
    /// `Name from Class as Other`: another class's alias.
    Import,
    /// `T $key text`: a key of an array a tag above it says.
    Key,
    /// `C<T>`: a class above the documented one, and its type arguments.
    Above,
    /// `C<T>`: a class whose members answer where the documented one has none.
    Mixin,
    /// `T $x`: what a parameter taken by reference holds past the call.
    Left,
    /// `T`: a type that says nothing of the declaration's own.
    Names,
}

/// A type only a docblock spells.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Word {
    /// The type it is.
    pub(crate) is: &'static str,
    /// Whether it is only some of that type's values.
    pub(crate) some: bool,
}

/// `queries/php/docblock`, read.
#[derive(Debug, Default)]
pub(crate) struct Vocabulary {
    tags: HashMap<&'static str, TagRole>,
    prefixes: Vec<&'static str>,
    /// Each type only a docblock spells, and the type it is.
    pub(crate) words: HashMap<&'static str, Word>,
}

impl Vocabulary {
    fn parse(document: &'static str) -> Result<Vocabulary, String> {
        let mut out = Vocabulary::default();
        for line in document.lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
            match line.split_whitespace().collect::<Vec<_>>()[..] {
                ["tag", spelling, role] => {
                    let role = match role {
                        "param" => TagRole::Param,
                        "return" => TagRole::Return,
                        "var" => TagRole::Var,
                        "global" => TagRole::Global,
                        "method" => TagRole::Method,
                        "property" => TagRole::Property,
                        "template" => TagRole::Template,
                        "alias" => TagRole::Alias,
                        "import" => TagRole::Import,
                        "key" => TagRole::Key,
                        "above" => TagRole::Above,
                        "mixin" => TagRole::Mixin,
                        "left" => TagRole::Left,
                        "names" => TagRole::Names,
                        _ => return Err(format!("`{line}`: no tag says `{role}`")),
                    };
                    out.tags.insert(spelling, role);
                }
                ["prefix", prefix] => out.prefixes.push(prefix),
                [line @ ("word" | "some"), spelling, is] => {
                    out.words.insert(spelling, Word { is, some: line == "some" });
                }
                _ => return Err(format!("`{line}` is no `tag`, `prefix`, `word` or `some` line")),
            }
        }
        Ok(out)
    }

    /// What the tag `text` opens with says, its rank, and the text after it.
    fn opening<'s>(&self, text: &'s str) -> Option<(TagRole, usize, &'s str)> {
        let end = text.find(|c: char| !(c.is_alphanumeric() || c == '-')).unwrap_or(text.len());
        let (role, rank) = self.tag(&text[..end])?;
        Some((role, rank, &text[end..]))
    }

    /// What the tag `spelling` says, and its rank among the tags that say
    /// it: a tool's own, in the document's order, then the plain one.
    fn tag(&self, spelling: &str) -> Option<(TagRole, usize)> {
        let of_tool = |(rank, p): (usize, &&str)| Some((*self.tags.get(spelling.strip_prefix(p)?.strip_prefix('-')?)?, rank));
        let plain = self.tags.get(spelling).map(|r| (*r, self.prefixes.len()));
        plain.or_else(|| self.prefixes.iter().enumerate().find_map(of_tool))
    }
}

pub(crate) fn vocabulary() -> &'static Vocabulary {
    static READ: OnceLock<Vocabulary> = OnceLock::new();
    // `the_docblock_document_reads` checks the bundled one.
    READ.get_or_init(|| Vocabulary::parse(include_str!("../../../../queries/php/docblock")).unwrap_or_default())
}

/// `line`, its leading `*` stripped.
fn unframed(line: &str) -> &str {
    let line = line.trim();
    line.strip_prefix('*').map_or(line, |rest| rest.strip_prefix(' ').unwrap_or(rest)).trim_end()
}

/// A docblock, read under the names in force `around` it. Its description is
/// the text before its first tag: a block of tags alone (`/** @var int */`)
/// describes nothing.
pub(super) fn docblock(comment: &str, around: &DocNames) -> Doc {
    let mut classes = Vec::new();
    let mut mentioned = Vec::new();
    let mut doc = Doc { names: around.clone(), ..Doc::default() };
    let Some(body) = comment.strip_prefix("/**") else { return doc };
    let body = body.strip_suffix("*/").unwrap_or(body);
    let words = vocabulary();
    let mut described = Vec::new();
    // Each tag runs to the next line that opens with one.
    let mut opens = Vec::new();
    for line in body.split_inclusive('\n') {
        let text = unframed(line);
        match text.trim_start().strip_prefix('@') {
            Some(tag) if words.opening(tag).is_some_and(|(role, ..)| role == TagRole::Key) => {}
            Some(tag) => opens.push(tag.as_ptr() as usize - body.as_ptr() as usize),
            None if opens.is_empty() => described.push(text),
            None => {}
        }
    }
    let text = described.join("\n");
    doc.text = Some(text.trim()).filter(|t| !t.is_empty()).map(str::to_string);

    let mut tags: Vec<(TagRole, usize, &str)> = opens
        .iter()
        .enumerate()
        .filter_map(|(i, &at)| {
            // The next tag's `@` is one byte before what it opens with.
            let tag = &body[at..opens.get(i + 1).map_or(body.len(), |next| next - 1)];
            words.opening(tag)
        })
        .collect();
    // The first tag to say a thing is the one read.
    tags.sort_by_key(|(_, rank, _)| *rank);

    // Every name first: a type may use one declared below it.
    let mut named = Vec::new();
    let mut imported = Vec::new();
    let mut templates = Vec::new();
    for &(role, _, text) in &tags {
        let mut said = text.split_whitespace();
        match (role, said.next()) {
            (TagRole::Template, Some(name)) => {
                let bound = matches!(said.next(), Some("of" | "as")).then(|| after(text, 2));
                named.push((name, bound));
                templates.push(name.to_string());
            }
            (TagRole::Alias, Some(name)) => named.push((name, Some(after(text, 1).trim_start_matches(['=', ' '])))),
            (TagRole::Import, Some(name)) => {
                let other = said.skip_while(|w| *w != "as").nth(1);
                named.push((other.unwrap_or(name), None));
                let (_, from) = text.split_once(" from ").unwrap_or_default();
                imported.push(from);
            }
            _ => {}
        }
    }
    for (name, _) in &named {
        doc.names.0.insert(name.to_string(), None);
    }
    for (name, spelled) in named {
        let read = spelled.and_then(|s| documented(s, &doc.names, &mut classes).0);
        let read = match templates.iter().any(|t| t == name) {
            true => Some(WrittenType::parameter(name, read)),
            false => read,
        };
        doc.names.0.insert(name.to_string(), read);
    }
    doc.templates = templates;
    for from in imported {
        documented(from, &doc.names, &mut classes);
    }

    let from = |s: &str| s.as_ptr() as usize - comment.as_ptr() as usize;
    for (role, _, text) in tags {
        match role {
            TagRole::Param => {
                let (read, rest) = documented(text, &doc.names, &mut classes);
                let taken = variable(rest);
                mentioned.extend(taken);
                let read = read.map(|t| keyed(t, taken.map_or(rest, |n| past(rest, n)), true, &doc.names, &mut classes));
                if let (Some(name), Some(read)) = (taken.filter(|n| doc.param(n).is_none()), read) {
                    doc.params.push((name.to_string(), read));
                }
            }
            TagRole::Left => {
                let (read, rest) = documented(text, &doc.names, &mut classes);
                let taken = variable(rest);
                mentioned.extend(taken);
                if let Some(name) = taken.filter(|n| doc.leaves(n).is_none()) {
                    doc.left.push((name.to_string(), read));
                }
            }
            TagRole::Return => {
                let (read, rest) = documented(text, &doc.names, &mut classes);
                let read = read.map(|t| keyed(t, rest, false, &doc.names, &mut classes));
                doc.returns = doc.returns.or(read);
            }
            TagRole::Above | TagRole::Mixin => {
                let (read, rest) = documented(text, &doc.names, &mut classes);
                let at = from(text.trim_start())..from(rest);
                doc.above.extend(read.map(|ty| NamedAbove { ty, forwards: role == TagRole::Mixin, at }));
            }
            TagRole::Names => {
                documented(text, &doc.names, &mut classes);
            }
            TagRole::Method => doc.members.extend(method(text, &doc.names, &mut classes, &from)),
            TagRole::Property => {
                let (ty, rest) = documented(text, &doc.names, &mut classes);
                let Some(name) = variable(rest) else { continue };
                let at = from(name)..from(name) + name.len();
                doc.members.push(DocMember {
                    written: name.to_string(),
                    spelled_as: format!("${name}"),
                    at: from(text.trim_start())..at.end,
                    name: at,
                    ty,
                    text: said_after(rest, name),
                    params: None,
                    is_static: false,
                });
            }
            TagRole::Var | TagRole::Global => {
                let (read, rest) = documented(text, &doc.names, &mut classes);
                let name = variable(rest);
                let read = read.map(|t| keyed(t, name.map_or(rest, |n| past(rest, n)), false, &doc.names, &mut classes));
                let at = from(text.trim_start())..name.map_or(from(rest), |n| from(n) + n.len());
                let claim = read.map(|ty| Claim { name: name.map(|n| (n.to_string(), from(n)..from(n) + n.len())), ty, at });
                match role {
                    TagRole::Global => {
                        mentioned.extend(name);
                        doc.globals.extend(claim);
                    }
                    _ => doc.vars.extend(claim),
                }
            }
            TagRole::Template | TagRole::Alias | TagRole::Import | TagRole::Key => {}
        }
    }
    let places = |names: Vec<&str>| {
        let at = |name: &str| name.as_ptr() as usize - comment.as_ptr() as usize;
        let mut places: Vec<_> = names.into_iter().map(|n| at(n)..at(n) + n.len()).collect();
        places.sort_by_key(|r| r.start);
        places
    };
    doc.classes = places(classes);
    doc.mentioned = places(mentioned);
    doc
}

/// What of `text`, which holds `name`, follows it.
fn past<'s>(text: &'s str, name: &str) -> &'s str {
    &text[name.as_ptr() as usize + name.len() - text.as_ptr() as usize..]
}

/// `ty`, its arrays with the keys the braces `rest` opens with list
/// (WordPress's `array $args { @type int $id }`); `sometimes`, each may be
/// missing.
fn keyed<'s>(ty: WrittenType, rest: &'s str, sometimes: bool, names: &DocNames, classes: &mut Vec<&'s str>) -> WrittenType {
    let Some(listed) = rest.trim_start().strip_prefix('{') else { return ty };
    match key_list(listed, sometimes, names, classes, 0).0 {
        Some(keys) => ty.with_keys(&keys),
        None => ty,
    }
}

/// The keys the lines of `text` list, up to the `}` that closes them, and
/// what follows it. `None` where none is listed.
fn key_list<'s>(text: &'s str, sometimes: bool, names: &DocNames, classes: &mut Vec<&'s str>, depth: u8) -> (Option<ArrayKeys>, &'s str) {
    let (mut keys, mut each) = (Vec::new(), None);
    let mut left = text;
    while !left.is_empty() {
        let (line, next) = left.split_once('\n').unwrap_or((left, ""));
        left = next;
        let line = unframed(line).trim_start();
        if line.starts_with('}') {
            break;
        }
        let tag = line.strip_prefix('@').and_then(|tag| vocabulary().opening(tag));
        let Some((TagRole::Key, _, said)) = tag else { continue };
        let (ty, rest) = documented(said, names, classes);
        let mut ty = ty.unwrap_or_else(|| WrittenType::Says(StatedType::unknown()));
        let Some(name) = variable(rest) else { continue };
        if depth < DEEPEST && past(rest, name).trim_start().starts_with('{') {
            let (inner, after) = key_list(left, sometimes, names, classes, depth + 1);
            left = after;
            ty = inner.map_or(ty.clone(), |keys| ty.with_keys(&keys));
        }
        // `...$0` is every entry no line names, whatever its key.
        match rest.trim_start().starts_with("...") {
            true => each = Some(ty),
            false => keys.push((name.to_string(), sometimes, ty)),
        }
    }
    let listed = !keys.is_empty() || each.is_some();
    (listed.then_some(ArrayKeys { these: keys, each }), left)
}

/// The method a `@method` tag declares: `[static] [T] name(params) [text]`.
/// `static` before a type is the modifier, and right before the name the
/// type.
fn method<'s>(text: &'s str, names: &DocNames, classes: &mut Vec<&'s str>, from: &dyn Fn(&str) -> usize) -> Option<DocMember> {
    let text = skipped(text);
    let modified = text.strip_prefix("static").filter(|t| t.starts_with(char::is_whitespace)).map(skipped);
    let modified = modified.filter(|t| headed(t).is_none());
    let typed = modified.unwrap_or(text);
    let (ty, rest) = match headed(typed) {
        Some(_) => (None, typed),
        None => documented(typed, names, classes),
    };
    let rest = skipped(rest);
    let name = headed(rest)?;
    let mut left = &rest[name.len()..];
    left = &left[left.find('(')? + 1..];
    let mut params = Vec::new();
    loop {
        left = skipped(left);
        if left.is_empty() || left.starts_with(')') {
            break;
        }
        if !left.starts_with(['$', '&', '.']) {
            left = skipped(documented(left, names, classes).1);
        }
        let end = item_end(left);
        let (item, after) = left.split_at(end);
        if let Some(name) = variable(item) {
            let marks = &item[..item.find('$').unwrap_or(0)];
            let pass = match marks.ends_with("...") {
                true => ParamPass::Rest,
                false => ParamPass::Either,
            };
            params.push(ParamInfo {
                name: format!("{marks}${name}"),
                default: item.split_once('=').map(|(_, d)| d.trim().to_string()),
                pass,
                key: (pass == ParamPass::Either).then(|| name.to_string()),
                invocant: Invocant::No,
                binding_site: None,
            });
        }
        left = after.strip_prefix(',').unwrap_or(after);
        if after.is_empty() {
            break;
        }
    }
    let left = left.strip_prefix(')').unwrap_or(left);
    let at = from(name)..from(name) + name.len();
    Some(DocMember {
        name: at,
        written: name.to_string(),
        spelled_as: name.to_string(),
        at: from(text)..from(left),
        ty,
        text: Some(left.lines().next()?.trim()).filter(|t| !t.is_empty()).map(str::to_string),
        params: Some(params),
        is_static: modified.is_some(),
    })
}

/// `text` past its blanks and the frame of the lines it runs over.
fn skipped(text: &str) -> &str {
    text.trim_start_matches(|c: char| c.is_whitespace() || c == '*')
}

/// The name `text` opens with, where its parameters follow it. `callable(`
/// opens a type.
fn headed(text: &str) -> Option<&str> {
    let end = text.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(text.len());
    let (name, after) = text.split_at(end);
    let params = after.strip_prefix('(')?;
    let types = name.is_empty() || ["callable", "Closure"].contains(&name) && params.contains(") ");
    (!types).then_some(name)
}

/// Where the parameter `text` opens with ends: at the comma or the closing
/// paren that is in no bracket or string of its default.
fn item_end(text: &str) -> usize {
    let (mut depth, mut quote) = (0u32, None);
    for (i, c) in text.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(' | '[') => depth += 1,
            (None, ',' | ')') if depth == 0 => return i,
            (None, ')' | ']') => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    text.len()
}

/// What `rest` says after the `name` in it, on its line.
fn said_after(rest: &str, name: &str) -> Option<String> {
    let past = name.as_ptr() as usize + name.len() - rest.as_ptr() as usize;
    let said = rest[past..].lines().next()?.trim();
    (!said.is_empty()).then(|| said.to_string())
}

/// `text` past its first `n` words.
fn after(text: &str, n: usize) -> &str {
    (0..n).fold(text, |t, _| {
        let t = t.trim_start();
        &t[t.find(char::is_whitespace).unwrap_or(t.len())..]
    })
}

/// The name of the variable `text` opens with (`$x`, `&$x`, `...$x`).
fn variable(text: &str) -> Option<&str> {
    let text = text.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '&' | '.' | '*'));
    let name = text.strip_prefix('$')?;
    let end = name.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(name.len());
    Some(&name[..end]).filter(|n| !n.is_empty())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_docblock_document_reads() {
        assert_eq!(super::Vocabulary::parse(include_str!("../../../../queries/php/docblock")).err(), None);
    }
}
