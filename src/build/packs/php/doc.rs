//! PHP's docblocks: the description, and what each tag says of the
//! declaration below it. What a tag or a docblock-only type name means is
//! data, `queries/php/docblock`.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::spelling::documented;
use crate::build::query_extract::{Claim, Doc, DocNames};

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
    /// `T of Bound`: a name for a type the caller picks.
    Template,
    /// `Name = T`: a name for a type.
    Alias,
    /// `Name from Class as Other`: another class's alias.
    Import,
    /// `T`: a type that says nothing of the declaration's own.
    Names,
}

/// `queries/php/docblock`, read.
#[derive(Debug, Default)]
pub(crate) struct Vocabulary {
    tags: HashMap<&'static str, TagRole>,
    prefixes: Vec<&'static str>,
    /// Each type only a docblock spells, and the type it is.
    pub(crate) words: HashMap<&'static str, &'static str>,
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
                        "template" => TagRole::Template,
                        "alias" => TagRole::Alias,
                        "import" => TagRole::Import,
                        "names" => TagRole::Names,
                        _ => return Err(format!("`{line}`: no tag says `{role}`")),
                    };
                    out.tags.insert(spelling, role);
                }
                ["prefix", prefix] => out.prefixes.push(prefix),
                ["word", spelling, means] => {
                    out.words.insert(spelling, means);
                }
                _ => return Err(format!("`{line}` is no `tag`, `prefix` or `word` line")),
            }
        }
        Ok(out)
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
    let mut described = Vec::new();
    // Each tag runs to the next line that opens with one.
    let mut opens = Vec::new();
    for line in body.split_inclusive('\n') {
        let text = unframed(line);
        match text.strip_prefix('@') {
            Some(tag) => opens.push(tag.as_ptr() as usize - body.as_ptr() as usize),
            None if opens.is_empty() => described.push(text),
            None => {}
        }
    }
    let text = described.join("\n");
    doc.text = Some(text.trim()).filter(|t| !t.is_empty()).map(str::to_string);

    let words = vocabulary();
    let mut tags: Vec<(TagRole, usize, &str)> = opens
        .iter()
        .enumerate()
        .filter_map(|(i, &at)| {
            // The next tag's `@` is one byte before what it opens with.
            let tag = &body[at..opens.get(i + 1).map_or(body.len(), |next| next - 1)];
            let end = tag.find(|c: char| !(c.is_alphanumeric() || c == '-')).unwrap_or(tag.len());
            let (role, rank) = words.tag(&tag[..end])?;
            Some((role, rank, &tag[end..]))
        })
        .collect();
    // The first tag to say a thing is the one read.
    tags.sort_by_key(|(_, rank, _)| *rank);

    // Every name first: a type may use one declared below it.
    let mut named = Vec::new();
    let mut imported = Vec::new();
    for &(role, _, text) in &tags {
        let mut said = text.split_whitespace();
        match (role, said.next()) {
            (TagRole::Template, Some(name)) => {
                let bound = matches!(said.next(), Some("of" | "as")).then(|| after(text, 2));
                named.push((name, bound));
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
        doc.names.0.insert(name.to_string(), read);
    }
    for from in imported {
        documented(from, &doc.names, &mut classes);
    }

    for (role, _, text) in tags {
        match role {
            TagRole::Param => {
                let (read, rest) = documented(text, &doc.names, &mut classes);
                let taken = variable(rest);
                mentioned.extend(taken);
                if let (Some(name), Some(read)) = (taken.filter(|n| doc.param(n).is_none()), read) {
                    doc.params.push((name.to_string(), read));
                }
            }
            TagRole::Return => {
                let (read, _) = documented(text, &doc.names, &mut classes);
                doc.returns = doc.returns.or(read);
            }
            TagRole::Names => {
                documented(text, &doc.names, &mut classes);
            }
            TagRole::Var | TagRole::Global => {
                let (read, rest) = documented(text, &doc.names, &mut classes);
                let name = variable(rest);
                let from = |s: &str| s.as_ptr() as usize - comment.as_ptr() as usize;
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
            TagRole::Template | TagRole::Alias | TagRole::Import => {}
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
