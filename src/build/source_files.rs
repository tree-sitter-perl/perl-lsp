//! A language's source files on disk: the directory walk every indexer and
//! dependency map shares, and the size-capped read-and-analyze every pack
//! file's indexing and re-parse goes through. Perl's workspace walk reads
//! and parses in place, under the same cap, to time each phase. An open
//! editor buffer is analyzed straight from memory, uncapped.

use crate::build::language_driver::LanguageDriver;
use crate::model::file_analysis::FileAnalysis;
use std::path::{Path, PathBuf};

/// The size at or over which a pack-language file is left unindexed.
pub const PACK_FILE_CAP: u64 = 2_000_000;

/// What one walk takes.
pub struct Walk<'a> {
    /// The extensions that make a file the language's.
    pub extensions: &'a [&'a str],
    /// Whether a file with one of them is the language's
    /// (`LanguageDriver::reads`).
    pub takes: &'a dyn Fn(&Path) -> bool,
    /// Files at or over this many bytes are left out, and listed.
    pub cap: u64,
    /// Directories the walk never enters: another tier owns them.
    pub skip: &'a [PathBuf],
    /// Honor `.gitignore` and the other standard filters. A workspace walk
    /// does; a walk inside a dependency directory must not, since projects
    /// routinely ignore the directory their dependencies install into.
    pub ignores: bool,
    /// Follow symlinked directories. An install routinely links its
    /// directories in; a workspace walk stays on the tree it was given.
    pub follow_links: bool,
}

/// A walk's answer.
#[derive(Default)]
pub struct Walked {
    pub files: Vec<PathBuf>,
    /// The files `Walk::cap` left out, with their sizes.
    pub oversize: Vec<(PathBuf, u64)>,
}

/// Every file of the language under `root`, in walk order. A `root` that is
/// itself a file is the one file.
pub fn walk(root: &Path, w: &Walk) -> Walked {
    use ignore::types::TypesBuilder;
    use ignore::WalkBuilder;
    let mut out = Walked::default();
    if w.extensions.is_empty() {
        return out;
    }
    let mut tb = TypesBuilder::new();
    for ext in w.extensions {
        let _ = tb.add("lang", &format!("*.{ext}"));
    }
    let _ = tb.select("lang");
    let Ok(types) = tb.build() else { return out };
    let skip: Vec<PathBuf> = w.skip.to_vec();
    let entries = WalkBuilder::new(root)
        .standard_filters(w.ignores)
        .follow_links(w.follow_links)
        .types(types)
        .sort_by_file_path(|a, b| a.cmp(b))
        .filter_entry(move |e| !skip.iter().any(|r| e.path().starts_with(r)))
        .build()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()) && (w.takes)(e.path()));
    for e in entries {
        let len = e.metadata().map(|m| m.len()).unwrap_or(0);
        if len >= w.cap {
            out.oversize.push((e.into_path(), len));
        } else {
            out.files.push(e.into_path());
        }
    }
    out
}

/// How a file opens.
#[derive(Debug, PartialEq, Eq)]
pub enum Opening {
    /// A `#!` line, with what follows the mark: what runs the file.
    RunBy(String),
    /// Text with no such line, or a file that can't be read.
    Text,
    Binary,
}

pub fn opening(path: &Path) -> Opening {
    use std::io::Read;
    let mut head = Vec::with_capacity(128);
    let read = std::fs::File::open(path).and_then(|f| f.take(128).read_to_end(&mut head));
    match head.strip_prefix(b"#!") {
        _ if read.is_err() => Opening::Text,
        Some(rest) => Opening::RunBy(String::from_utf8_lossy(rest.split(|b| *b == b'\n').next().unwrap_or_default()).into_owned()),
        None if head.contains(&0) => Opening::Binary,
        None => Opening::Text,
    }
}

/// Say what a walk's size cap left out, once per walk: a skipped file gets
/// no diagnostics from `--check` or the workspace index, and silence there
/// reads as "no problems found". The open-doc path has no cap — the editor
/// still analyzes these on didOpen.
pub fn report_oversize(oversize: &[(PathBuf, u64)], cap: u64) {
    if oversize.is_empty() {
        return;
    }
    let mut oversize = oversize.to_vec();
    oversize.sort();
    // eprintln, not log — the CLI runs without a logger.
    eprintln!(
        "perl-lsp: {} file(s) over the {} MB index cap were skipped \
         (no --check/workspace diagnostics for them; opening in an editor still works):",
        oversize.len(),
        cap as f64 / 1e6
    );
    for (p, len) in &oversize {
        eprintln!("perl-lsp:   {:.1} MB  {}", *len as f64 / 1e6, p.display());
    }
}

/// `path` read (as `util::text::read_source` reads it) and analyzed in
/// `driver`'s language. `None` when it cannot be read, is at or over `cap`
/// bytes, or its analysis panics; a panic is
/// reported with the file it hit, since one that doesn't name its file
/// costs a bisection.
pub fn analyze_file(driver: &dyn LanguageDriver, path: &Path, cap: u64) -> Option<FileAnalysis> {
    // Stat before reading: a generated gigabyte under `vendor/` is refused
    // without being read whole first.
    if std::fs::metadata(path).ok()?.len() >= cap {
        return None;
    }
    // The cap is on bytes: Latin-1 decoding widens every high byte to two.
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() as u64 >= cap {
        return None;
    }
    let source = crate::util::text::decode_source(bytes);
    let analyzed =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| driver.analyze_with_path(&source, Some(path))));
    if analyzed.is_err() {
        eprintln!("perl-lsp: panic while analyzing {}; file skipped", path.display());
    }
    analyzed.ok()
}

#[cfg(test)]
#[path = "source_files_tests.rs"]
mod tests;
