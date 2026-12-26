//! `perl-lsp: ignore(check-name) reason` comments: which findings the file
//! asks not to be shown (`docs/adr/ignore-comments.md`).

use super::*;

/// One ignore, as its comment writes it. Whether its names are checks at all
/// is asked when findings are reported, never here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IgnoreComment {
    /// From `perl-lsp:` to the closing parenthesis.
    pub span: Span,
    /// The whole comment it is written in.
    pub comment: Span,
    /// Empty where the comment names no check.
    pub names: Vec<IgnoredName>,
    pub covers: IgnoreCover,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IgnoredName {
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IgnoreCover {
    /// `ignore`: the statement or list item it is written on, without the
    /// bodies inside it.
    Spans(Vec<Span>),
    /// `ignore-file` above the first statement.
    File,
    /// `ignore-file` below it, which covers nothing.
    FileTooLate,
}

impl IgnoreComment {
    pub fn covers(&self, at: Point) -> bool {
        match &self.covers {
            IgnoreCover::Spans(spans) => spans.iter().any(|s| s.start <= at && at < s.end),
            IgnoreCover::File => true,
            IgnoreCover::FileTooLate => false,
        }
    }


    /// Every position it holds, moved by `to`.
    #[cfg(feature = "pack-langs")]
    pub fn map_spans(&mut self, to: &impl Fn(Span) -> Span) {
        let IgnoreComment { span, comment, names, covers } = self;
        *span = to(*span);
        *comment = to(*comment);
        for n in names {
            n.span = to(n.span);
        }
        if let IgnoreCover::Spans(spans) = covers {
            for s in spans {
                *s = to(*s);
            }
        }
    }

    pub fn heap_bytes(&self) -> usize {
        self.names.capacity() * std::mem::size_of::<IgnoredName>()
            + self.names.iter().map(|n| n.name.capacity()).sum::<usize>()
            + match &self.covers {
                IgnoreCover::Spans(spans) => vcap(spans),
                IgnoreCover::File | IgnoreCover::FileTooLate => 0,
            }
    }
}
