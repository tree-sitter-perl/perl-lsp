//! What a file runs by path: `do "x.pl"`, `require "$dir/FHEM/$name.pm"`.
//! A `use` or a `require Foo::Bar` names a module and is an import row
//! (`imports`); this is the other half, where the file is spelled.

use serde::{Deserialize, Serialize};

use super::Span;

/// One stretch of a [`StringPattern`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Piece {
    Text(String),
    /// Text the source does not fix: a parameter, a call, an environment
    /// variable. Any length, none included.
    Gap,
}

/// How many bytes of a string put together from parts are kept. A string
/// appended to itself forty times is a terabyte.
const SPELLING_BYTES: usize = 4096;

/// A string as far as the source spells it. Never two gaps or two texts in a
/// row, so equal spellings compare equal.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StringPattern(Vec<Piece>);

impl StringPattern {
    pub fn text(text: impl Into<String>) -> Self {
        let mut out = StringPattern::default();
        out.push(Piece::Text(text.into()));
        out
    }

    pub fn gap() -> Self {
        StringPattern(vec![Piece::Gap])
    }

    pub fn pieces(&self) -> &[Piece] {
        &self.0
    }

    pub fn push(&mut self, piece: Piece) {
        match (self.0.last_mut(), piece) {
            (_, Piece::Text(t)) if t.is_empty() => {}
            (Some(Piece::Text(last)), Piece::Text(t)) => last.push_str(&t),
            (Some(Piece::Gap), Piece::Gap) => {}
            (_, piece) => self.0.push(piece),
        }
    }

    /// `self` followed by `tail`, which is a gap where it would take the
    /// string past [`SPELLING_BYTES`].
    pub fn then(&self, tail: &StringPattern) -> StringPattern {
        let mut out = self.clone();
        if self.spelled_len() + tail.spelled_len() > SPELLING_BYTES {
            out.push(Piece::Gap);
            return out;
        }
        for piece in &tail.0 {
            out.push(piece.clone());
        }
        out
    }

    /// The bytes the source fixes.
    pub fn spelled_len(&self) -> usize {
        self.0.iter().map(|p| if let Piece::Text(t) = p { t.len() } else { 0 }).sum()
    }

    /// The string itself, when the source fixes all of it.
    pub fn complete(&self) -> Option<&str> {
        match self.0.as_slice() {
            [] => Some(""),
            [Piece::Text(t)] => Some(t),
            _ => None,
        }
    }

    /// Whether the source fixes any of it.
    pub fn fixes_text(&self) -> bool {
        self.0.iter().any(|p| matches!(p, Piece::Text(_)))
    }

    /// Whether it narrows down a file: some letter or digit of a file or
    /// folder name is fixed. An extension alone (`"$dir/$name.pm"`) is a kind
    /// of file, not a file.
    pub fn names_a_file(&self) -> bool {
        let last = self.0.len().saturating_sub(1);
        self.0.iter().enumerate().any(|(i, piece)| {
            let Piece::Text(text) = piece else { return false };
            let named = match text.rfind('.') {
                Some(dot) if i == last && !text[dot..].contains('/') => &text[..dot],
                _ => text,
            };
            named.contains(|c: char| c.is_alphanumeric())
        })
    }
}

impl std::fmt::Display for StringPattern {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for piece in &self.0 {
            match piece {
                Piece::Text(t) => f.write_str(t)?,
                Piece::Gap => f.write_str("…")?,
            }
        }
        Ok(())
    }
}

/// One file run by path. `do FILE` and `require FILE` compile the file into
/// the package that runs it, so a file with no `package` line of its own
/// fills `package`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileLoad {
    pub path: StringPattern,
    /// The package in force at the load.
    pub package: String,
    /// The path expression.
    pub span: Span,
}
