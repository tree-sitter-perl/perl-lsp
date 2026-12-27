//! A text the source fixes.

use super::*;
use crate::model::file_analysis::StringPattern;
use std::fmt;
use std::ops::Deref;

/// A text whose every part is known: a literal with its escapes read, a
/// word, an interpolation whose variables all hold known texts. Only this
/// module makes one, so nothing downstream can hand on `copy_$type`, or
/// `caf\x{e9}`, as if it were the string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
#[serde(transparent)]
pub struct KnownText(String);

impl KnownText {
    /// The value of a quoted node with nothing left to run: its escapes read,
    /// empty for an empty literal. `None` where it interpolates, or where an
    /// escape says more than one character plainly (`\x41`, `\Q`).
    pub(crate) fn quoted(node: Node, src: &[u8]) -> Option<KnownText> {
        Self::whole(&spelled(node, src, &mut |_| StringPattern::gap()))
    }

    /// The string itself, where nothing of `pattern` is a gap.
    pub(crate) fn whole(pattern: &StringPattern) -> Option<KnownText> {
        pattern.complete().map(|text| KnownText(text.to_string()))
    }

    /// Every one of `patterns` whole, or `None` for all of them.
    pub(crate) fn all(patterns: &[StringPattern]) -> Option<Vec<KnownText>> {
        patterns.iter().map(Self::whole).collect()
    }

    /// A bareword, or a fat comma's key: the text is the value.
    pub(crate) fn word(node: Node, src: &[u8]) -> Option<KnownText> {
        let is_word = matches!(node.kind_of(), Kind::Bareword | Kind::AutoquotedBareword);
        Some(KnownText(node.utf8_text(src).ok().filter(|_| is_word)?.to_string()))
    }

    /// An array's own name, sigil kept, for a list that stands for what the
    /// array holds once the file has run.
    pub(crate) fn array_name(node: Node, src: &[u8]) -> Option<KnownText> {
        Some(KnownText(node.utf8_text(src).ok().filter(|_| node.is(Kind::Array))?.to_string()))
    }

    /// What `__PACKAGE__` says where `name` is the package.
    pub(crate) fn package(name: String) -> KnownText {
        KnownText(name)
    }

    /// A word of a `qw` list.
    pub(super) fn listed(word: &str) -> KnownText {
        KnownText(word.to_string())
    }

    /// A text a plugin states.
    pub(crate) fn stated(text: String) -> KnownText {
        KnownText(text)
    }
}

/// A quoted node as far as the source fixes it, where `value` gives what each
/// part it interpolates holds. An escape that is not plainly one character is
/// a gap, as is anything that is no quoted node.
pub(crate) fn spelled<'t>(node: Node<'t>, src: &[u8], value: &mut dyn FnMut(Node<'t>) -> StringPattern) -> StringPattern {
    let interpolates = match node.kind_of() {
        Kind::InterpolatedStringLiteral => true,
        Kind::StringLiteral => false,
        _ => return StringPattern::gap(),
    };
    let mut out = StringPattern::default();
    let Some(content) = string_content(node) else { return out };
    let known = |text: Option<String>| text.map_or_else(StringPattern::gap, StringPattern::text);
    let written = |from: usize, to: usize| known(src.get(from..to).and_then(|s| String::from_utf8(s.to_vec()).ok()));
    let mut at = content.start_byte();
    for part in content.named() {
        out = out.then(&written(at, part.start_byte()));
        at = part.end_byte();
        match part.kind_of() {
            Kind::EscapedDelimiter | Kind::EscapeSequence => out = out.then(&known(escaped(part, src, interpolates))),
            _ => out = out.then(&value(part)),
        }
    }
    out.then(&written(at, content.end_byte()))
}

/// How many ways one string is read. Twenty choices in one string are a
/// million spellings.
const SPELLINGS: usize = 1024;

/// What a choice is made for: a name, or the expression that picks.
#[derive(PartialEq, Eq)]
enum Chooser {
    Name(String),
    At(usize),
}

/// What the variables an expression reads hold, one way at a time. A
/// variable read twice holds one text in both places: `"$_-$_"` over `a b`
/// is two strings, not four.
#[derive(Default)]
pub(crate) struct Choices {
    held: Vec<Held>,
}

struct Held {
    what: Chooser,
    texts: Vec<StringPattern>,
    at: usize,
}

impl Choices {
    /// Every string `read` gives, one for each way its variables may be set.
    pub(crate) fn every(mut read: impl FnMut(&mut Choices) -> StringPattern) -> Vec<StringPattern> {
        let mut choices = Choices::default();
        let mut out = Vec::new();
        loop {
            out.push(read(&mut choices));
            if !choices.next() {
                return out;
            }
        }
    }

    /// What `name` holds this time; `texts` says all it may hold, and a name
    /// that holds none of them is a gap.
    pub(crate) fn pick(&mut self, name: &str, texts: impl FnOnce() -> Vec<StringPattern>) -> StringPattern {
        self.held_by(Chooser::Name(name.to_string()), texts)
    }

    /// [`Self::pick`] for an expression that is one of several.
    pub(crate) fn pick_at(&mut self, chosen: Node, texts: impl FnOnce() -> Vec<StringPattern>) -> StringPattern {
        self.held_by(Chooser::At(chosen.id()), texts)
    }

    /// One that would take the ways past the limit is a gap.
    fn held_by(&mut self, what: Chooser, texts: impl FnOnce() -> Vec<StringPattern>) -> StringPattern {
        let i = self.held.iter().position(|h| h.what == what).unwrap_or_else(|| {
            let mut texts = texts();
            let ways = self.held.iter().map(|h| h.texts.len().max(1)).product::<usize>();
            if ways > 1 && texts.len() > 1 && ways * texts.len() > SPELLINGS {
                texts = vec![StringPattern::gap()];
            }
            self.held.push(Held { what, texts, at: 0 });
            self.held.len() - 1
        });
        self.held[i].texts.get(self.held[i].at).cloned().unwrap_or_else(StringPattern::gap)
    }

    /// Moves on, the variable read last first. False once every way is done.
    fn next(&mut self) -> bool {
        for held in self.held.iter_mut().rev() {
            held.at += 1;
            if held.at < held.texts.len() {
                return true;
            }
            held.at = 0;
        }
        false
    }
}

/// The text an escape stands for, where that is plain.
fn escaped(escape: Node, src: &[u8], interpolates: bool) -> Option<String> {
    let said = escape.text(src)?.strip_prefix('\\')?;
    if escape.is(Kind::EscapedDelimiter) || !interpolates {
        return Some(said.to_string());
    }
    Some(match said {
        "n" => "\n".into(),
        "t" => "\t".into(),
        "r" => "\r".into(),
        "f" => "\x0c".into(),
        "a" => "\x07".into(),
        "e" => "\x1b".into(),
        "b" => "\x08".into(),
        _ => {
            let mut chars = said.chars();
            let c = chars.next().filter(|c| !c.is_alphanumeric())?;
            match chars.next() {
                Some(_) => return None,
                None => c.to_string(),
            }
        }
    })
}

impl Deref for KnownText {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl From<&KnownText> for StringPattern {
    fn from(text: &KnownText) -> StringPattern {
        StringPattern::text(&*text.0)
    }
}

impl From<KnownText> for String {
    fn from(text: KnownText) -> String {
        text.0
    }
}

impl fmt::Display for KnownText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
