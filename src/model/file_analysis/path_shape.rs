//! A path the source spells in part, matched against the paths of the
//! project: `do "$dir/FHEM/$m.pm"` against its files, `use lib
//! "$Bin/../../Kernel/cpan-lib"` against its folders. One matcher, so a load
//! and a search root read a computed path alike.

use super::{Piece, StringPattern};
use std::path::{Path, PathBuf};

/// Where a path starts.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Anchor {
    /// `/etc/app/config.pl`.
    Root,
    /// `./web-lib.pl`, `../web-lib.pl`: this many directories up.
    Relative { up: usize },
    /// `__DIR__ . '/../x.php'`: this many directories up from the file it is
    /// written in, and nowhere else.
    Here { up: usize },
    /// `"$dir/web-lib.pl"`: a directory the source does not name.
    Anywhere,
    /// `"$os-lib.pl"`: a name beside the loader as `linux-lib.pl` is, or,
    /// where nothing there fits, a path from a directory `$os` names.
    NameOrAnywhere,
}

/// A path by component, each as far as the source fixes it. A gap
/// stays inside its component, except at the front, where it stands for any
/// directory.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct PathShape {
    pub(crate) anchor: Anchor,
    parts: Vec<StringPattern>,
}

impl PathShape {
    pub(crate) fn of(path: &StringPattern) -> PathShape {
        let mut shape = PathShape {
            anchor: match path.pieces() {
                [Piece::Gap, Piece::Text(t), ..] if !t.starts_with('/') => Anchor::NameOrAnywhere,
                [Piece::Gap, ..] => Anchor::Anywhere,
                [Piece::Here, ..] => Anchor::Here { up: 0 },
                [Piece::Text(t), ..] if t.starts_with('/') => Anchor::Root,
                _ => Anchor::Relative { up: 0 },
            },
            parts: Vec::new(),
        };
        let mut part = StringPattern::default();
        for piece in path.pieces() {
            match piece {
                Piece::Gap => part.push(Piece::Gap),
                Piece::Here => {}
                Piece::Text(text) => {
                    for (i, word) in text.split('/').enumerate() {
                        if i > 0 {
                            shape.close(std::mem::take(&mut part));
                        }
                        part.push(Piece::Text(word.to_string()));
                    }
                }
            }
        }
        shape.close(part);
        shape
    }

    fn close(&mut self, part: StringPattern) {
        let leads = self.parts.is_empty() && self.anchor == Anchor::Anywhere;
        match part.complete() {
            Some("" | ".") => {}
            Some("..") => {
                if self.parts.pop().is_none() {
                    if let Anchor::Relative { up } | Anchor::Here { up } = &mut self.anchor {
                        *up += 1;
                    }
                }
            }
            None if leads && !part.fixes_text() => {}
            _ => self.parts.push(part),
        }
    }

    /// Whether a file the project does not hold may be the one: some name in
    /// the path is not spelled out, or the folder it starts in is not.
    /// TODO(script-folder): `"$FindBin::Bin/x.pl"` does say its folder.
    pub(crate) fn leaves_open(&self) -> bool {
        matches!(self.anchor, Anchor::Anywhere | Anchor::NameOrAnywhere) || self.parts.is_empty() || self.parts.iter().any(|p| p.complete().is_none())
    }

    /// The directory the parts start in, when they are how `path` ends.
    pub(crate) fn start_in<'p>(&self, path: &'p Path) -> Option<&'p Path> {
        let mut names = path.components().rev();
        for part in self.parts.iter().rev() {
            if !part.may_spell(names.next()?.as_os_str().to_str()?) {
                return None;
            }
        }
        path.ancestors().nth(self.parts.len())
    }

    pub(crate) fn is_relative(&self) -> bool {
        matches!(self.anchor, Anchor::Relative { .. })
    }

    /// The last component; `None` for a path that fixes none.
    pub(crate) fn last(&self) -> Option<&StringPattern> {
        self.parts.last()
    }

    /// Whether the path may be the folder `dir`, a relative one starting from
    /// one of `bases`.
    pub(crate) fn names_folder(&self, dir: &Path, bases: &[PathBuf]) -> bool {
        self.start_in(dir).is_some_and(|start| match self.anchor {
            Anchor::Root => start == Path::new("/"),
            // No reader hands over the file such a path is written in.
            Anchor::Here { .. } => false,
            Anchor::Relative { up } => bases.iter().any(|base| base.ancestors().nth(up) == Some(start)),
            // No part fixed: any folder at all, which says nothing.
            Anchor::Anywhere | Anchor::NameOrAnywhere => !self.parts.is_empty(),
        })
    }
}
