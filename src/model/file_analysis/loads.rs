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
    /// The directory of the file it is written in (PHP's `__DIR__`).
    Here,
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

    pub fn here() -> Self {
        StringPattern(vec![Piece::Here])
    }

    /// `path` from the folder of the file that names it, a `*` in it any part of one name.
    pub fn beside(path: &str) -> Self {
        let mut out = StringPattern::here();
        out.push(Piece::Text("/".to_string()));
        for (nth, text) in path.split('*').enumerate() {
            if nth > 0 {
                out.push(Piece::Gap);
            }
            out.push(Piece::Text(text.to_string()));
        }
        out
    }

    /// The file it is the path of, written in a file of `dir`: `None` where
    /// the source leaves any of it open, or starts it anywhere else.
    pub fn file_from(&self, dir: &std::path::Path) -> Option<std::path::PathBuf> {
        match self.0.as_slice() {
            [Piece::Here, Piece::Text(rest)] => rest.strip_prefix('/').map(|rest| dir.join(rest)),
            _ => None,
        }
    }

    /// Whether some part of the string is fixed.
    pub fn has_text(&self) -> bool {
        self.0.iter().any(|p| matches!(p, Piece::Text(_)))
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

    /// The path these parts name, one inside the other: `/` between them, and
    /// never two in a row.
    pub fn joined_path(parts: &[StringPattern]) -> StringPattern {
        let slash = StringPattern::text("/");
        let whole = parts.iter().enumerate().fold(StringPattern::default(), |path, (i, part)| match i {
            0 => part.clone(),
            _ => path.then(&slash).then(part),
        });
        let mut out = StringPattern::default();
        for piece in whole.0 {
            match piece {
                Piece::Text(text) => {
                    let mut one = String::with_capacity(text.len());
                    text.chars().for_each(|c| if c != '/' || !one.ends_with('/') { one.push(c) });
                    out.push(Piece::Text(one));
                }
                gap => out.push(gap),
            }
        }
        out
    }

    /// The same path from the root: a relative one starts in a directory the
    /// source does not say.
    pub fn absolute_path(self) -> StringPattern {
        match self.0.first() {
            Some(Piece::Text(text)) if !text.starts_with('/') => StringPattern::joined_path(&[StringPattern::gap(), self]),
            _ => self,
        }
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

    /// What is before and after the last `separator` the source spells.
    pub fn around_last(&self, separator: &str) -> Option<(StringPattern, StringPattern)> {
        let (i, at) = self.0.iter().enumerate().rev().find_map(|(i, piece)| match piece {
            Piece::Text(t) => t.rfind(separator).map(|at| (i, at)),
            Piece::Gap | Piece::Here => None,
        })?;
        let Piece::Text(text) = &self.0[i] else { return None };
        let mut before = StringPattern(self.0[..i].to_vec());
        before.push(Piece::Text(text[..at].to_string()));
        let mut after = StringPattern::text(&text[at + separator.len()..]);
        self.0[i + 1..].iter().for_each(|piece| after.push(piece.clone()));
        Some((before, after))
    }

    /// Whether the string may be `text`.
    pub fn may_spell(&self, text: &str) -> bool {
        fn at(pieces: &[Piece], text: &str) -> bool {
            match pieces {
                [] => text.is_empty(),
                [Piece::Text(t), rest @ ..] => text.strip_prefix(t.as_str()).is_some_and(|tail| at(rest, tail)),
                // Which directory that is, the text alone doesn't say.
                [Piece::Here, ..] => false,
                [Piece::Gap] => true,
                // The next piece is text: try each place it occurs.
                [Piece::Gap, rest @ ..] => match rest.first() {
                    Some(Piece::Text(t)) => text.match_indices(t.as_str()).any(|(i, _)| at(rest, &text[i..])),
                    _ => at(rest, text),
                },
            }
        }
        at(&self.0, text)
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
                Piece::Here => f.write_str("<here>")?,
            }
        }
        Ok(())
    }
}

/// One file run by path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileLoad {
    pub path: StringPattern,
    /// The package in force at the load, where the file run joins it: Perl's
    /// `do FILE` and `require FILE` compile the file into the package that
    /// runs it, so one with no `package` line of its own fills that. `None`
    /// where a file's names are its own whoever runs it (PHP).
    pub package: Option<String>,
    /// The path expression.
    pub span: Span,
    pub runs: LoadRuns,
}

/// Whether running a file runs a load it writes: what its text says, with
/// nothing asked of the values it tests. A run the file stops (`die`,
/// `exit`) is over, so what stands past one still counts as run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LoadRuns {
    Always,
    /// Whenever the `nth` of the `arms` ways through the file's branch
    /// numbered `of` is taken, one of which always is.
    OnArm { of: u16, nth: u16, arms: u16 },
    /// It may be passed over, or fail and leave the file running (in an
    /// `eval`), or nothing says.
    #[default]
    Maybe,
}

/// What a question of which files run together says of a file the project does
/// not hold, one a `do "./$os-lib.pl"` may find on another install.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unseen {
    /// It may be there, and may load any file that is: what a proof asks.
    MayRun,
    /// Only the project's own files run: what tells a guess from a better one.
    LeftOut,
}
