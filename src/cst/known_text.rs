//! A text the source fixes.

use super::*;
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
        Self::interpolated(node, src, &mut |_| None)
    }

    /// The value of a quoted node, where `value` gives what each part it
    /// interpolates holds; none for one part is none for the whole.
    pub(crate) fn interpolated<'t>(
        node: Node<'t>,
        src: &[u8],
        value: &mut dyn FnMut(Node<'t>) -> Option<KnownText>,
    ) -> Option<KnownText> {
        let interpolates = match node.kind_of() {
            Kind::InterpolatedStringLiteral => true,
            Kind::StringLiteral => false,
            _ => return None,
        };
        let mut out = String::new();
        let Some(content) = string_content(node) else { return Some(KnownText(out)) };
        let mut at = content.start_byte();
        let written = |from: usize, to: usize| std::str::from_utf8(src.get(from..to)?).ok();
        for part in content.named() {
            out.push_str(written(at, part.start_byte())?);
            at = part.end_byte();
            match part.kind_of() {
                Kind::EscapedDelimiter | Kind::EscapeSequence => out.push_str(&escaped(part, src, interpolates)?),
                _ => out.push_str(&value(part)?),
            }
        }
        out.push_str(written(at, content.end_byte())?);
        Some(KnownText(out))
    }

    /// A bareword, or a fat comma's key: the text is the value.
    pub(crate) fn word(node: Node, src: &[u8]) -> Option<KnownText> {
        let is_word = matches!(node.kind_of(), Kind::Bareword | Kind::AutoquotedBareword);
        Some(KnownText(node.utf8_text(src).ok().filter(|_| is_word)?.to_string()))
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

    /// This text, then `tail` (`$a . $b`).
    pub(crate) fn then(mut self, tail: &KnownText) -> KnownText {
        self.0.push_str(&tail.0);
        self
    }
}

/// What the variables an expression reads hold, one way at a time. A
/// variable read twice holds one text in both places: `"$_-$_"` over `a b`
/// is two strings, not four.
#[derive(Default)]
pub(crate) struct Choices {
    held: Vec<Held>,
}

struct Held {
    name: String,
    texts: Vec<KnownText>,
    at: usize,
}

impl Choices {
    /// Every text `read` gives, one for each way its variables may be set.
    /// Empty where it gives none for one of them.
    pub(crate) fn every(mut read: impl FnMut(&mut Choices) -> Option<KnownText>) -> Vec<KnownText> {
        let mut choices = Choices::default();
        let mut out = Vec::new();
        loop {
            let Some(text) = read(&mut choices) else { return Vec::new() };
            out.push(text);
            if !choices.next() {
                return out;
            }
        }
    }

    /// What `name` holds this time; `texts` says all it may hold.
    pub(crate) fn pick(&mut self, name: &str, texts: impl FnOnce() -> Vec<KnownText>) -> Option<KnownText> {
        let i = self.held.iter().position(|h| h.name == name).unwrap_or_else(|| {
            self.held.push(Held { name: name.to_string(), texts: texts(), at: 0 });
            self.held.len() - 1
        });
        self.held[i].texts.get(self.held[i].at).cloned()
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
