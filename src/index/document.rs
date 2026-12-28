use std::sync::Arc;

use tree_sitter::{InputEdit, Point, Tree};

use crate::build::builder;
use crate::model::file_analysis::{FileAnalysis, SymKind};

/// Lightweight structural skeleton that survives parse degradation.
/// Updated only when the current parse has >= as many entries as before.
/// Entries validated against source text to handle legitimate deletions.
#[derive(Debug, Clone, Default)]
pub struct StableOutline {
    pub packages: Vec<(String, usize)>,  // (name, line)
    pub imports: Vec<(String, usize)>,   // (module_name, line)
    pub subs: Vec<(String, usize)>,      // (name, line)
}

pub struct Document {
    pub text: String,
    /// For Perl, the tree as Perl reads it (`builder::parse_as_read`): the
    /// cursor tier and the analysis read one tree.
    pub tree: Tree,
    /// `Arc` so a request handler can clone a cheap owned handle and DROP the
    /// `OpenDocs` read guard before running `resolve()` — which re-locks the
    /// open shards via `for_each_open`. Holding the guard across that reentrant
    /// read deadlocks against a concurrently queued writer (an edit's rebuild
    /// or `OpenDocs::enrich_open`'s swap): parking_lot's writer-preference
    /// blocks the second read behind the queued writer, which waits on the
    /// first read.
    pub analysis: Arc<FileAnalysis>,
    pub stable_outline: StableOutline,
    /// Driver id: "perl" (the reference path) or a pack language ("cpp").
    /// The FileAnalysis-based handlers are language-agnostic; the
    /// tree/cursor handlers (completion, signature-help, selection-range)
    /// consult the driver's declared `DriverCaps` through this id.
    pub language: &'static str,
    /// The freshness record's source: this doc's Surface, projected at BUILD
    /// time from the pristine analysis — before `OpenDocs::enrich_open`
    /// swaps an enriched copy into `analysis`. `Surface::project`'s contract
    /// is the file's OWN facts; an enriched projection would fingerprint
    /// imported types and flip-flop verdicts against the workspace indexer's
    /// pre-enrichment records (spurious Changed storms on body edits).
    /// Retained per open doc (bounded by editor tabs) so the record never
    /// depends on when enrichment ran. Perl-only; pack freshness is the
    /// invalidator's disk-side gate.
    pub baseline_surface: Option<Arc<BuiltSurface>>,
    /// The file's path, for cross-file analysis (C++ resolves #include'd
    /// macros relative to it, Perl the files that share its `main`). `None`
    /// for a buffer that is no file.
    pub path: Option<std::path::PathBuf>,
    /// The file's canonical spelling, stamped by `OpenDocs` as the document
    /// enters the store, so a query reads it instead of resolving the URL.
    pub canonical_path: crate::util::canonical_path::CanonicalPath,
    /// What the cursor tier asks this document besides its text, tree and
    /// analysis. A handler clones it out of the store guard with those, so
    /// all four are of one moment.
    pub cursor: crate::build::cursor_sentinel::DocCursor,
}

/// What a build shows to other files, projected when the freshness record
/// first asks: the document's own verbs never read it, so an edit answers
/// them before this is paid, and a build the next keystroke replaces never
/// pays it.
pub struct BuiltSurface(std::sync::Mutex<Projection>);

enum Projection {
    /// The pristine analysis, let go once projected.
    Built(Arc<FileAnalysis>),
    /// The surface and what the build answers (`edge_digest`), which the next
    /// edit is compared with.
    Projected(crate::model::surface::Surface, u64),
}

impl BuiltSurface {
    fn of(built: &Arc<FileAnalysis>) -> Option<Arc<Self>> {
        Some(Arc::new(BuiltSurface(std::sync::Mutex::new(Projection::Built(Arc::clone(built))))))
    }

    #[cfg(test)]
    pub fn is_projected(&self) -> bool {
        matches!(&*self.0.lock().unwrap(), Projection::Projected(..))
    }

    /// The surface and its answers. The first ask solves what the file answers: take it off
    /// the store's lock, on a thread that may block.
    pub fn read(&self) -> (crate::model::surface::Surface, u64) {
        // A projection that panicked left the build in place.
        let mut held = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Projection::Built(built) = &*held {
            // One memo for both: they ask the same questions of the file.
            let _answer_memo = crate::model::witnesses::FoldMemoScope::enter_unless_open();
            let surface = crate::model::surface::Surface::project(built.as_ref());
            let answers = crate::model::surface::edge_digest(built.as_ref());
            *held = Projection::Projected(surface, answers);
        }
        match &*held {
            Projection::Projected(surface, answers) => (surface.clone(), *answers),
            Projection::Built(_) => unreachable!("projected above"),
        }
    }
}

impl Document {
    /// Build a pack-language document through its driver (the multi-
    /// language path). Holds the original-source tree + the driver's
    /// analysis. Full reparse on update (no incremental for v1).
    pub fn new_routed(
        text: String,
        driver: &dyn crate::build::language_driver::LanguageDriver,
        path: Option<std::path::PathBuf>,
    ) -> Option<Self> {
        let mut parser = driver.make_parser();
        let tree = parser.parse(&text, None)?;
        let analysis = driver.analyze_with_path(&text, path.as_deref());
        let stable_outline = StableOutline::from_analysis(&analysis);
        Some(Document {
            text,
            tree,
            analysis: Arc::new(analysis),
            stable_outline,
            language: driver.id(),
            baseline_surface: None,
            path,
            canonical_path: Default::default(),
            cursor: Default::default(),
        })
    }

    /// A Perl document. `path` is the file it is: whose `main` it shares and
    /// what its `do` lines load are asked by it.
    pub fn new(text: String, path: Option<std::path::PathBuf>) -> Option<Self> {
        Self::read_with(text, path, &[])
    }

    /// `new`, read with the prototypes other files give the subs it calls
    /// (`FileAnalysis::imported_prototypes`).
    pub fn read_with(
        text: String,
        path: Option<std::path::PathBuf>,
        imported: &[crate::model::file_analysis::PrototypeRow],
    ) -> Option<Self> {
        let _file = crate::util::timings::current_file_scope(crate::util::slow_files::Work::Reading, path.as_deref());
        let mut parser = create_parser();
        let t0 = std::time::Instant::now();
        let read = builder::parse_as_read(&mut parser, text.as_bytes(), None, imported)?;
        let elapsed = t0.elapsed();
        if elapsed.as_millis() > 100 {
            log::warn!("Slow parse (new): {:?} for {} bytes", elapsed, text.len());
        }
        if crate::util::timings::phases_enabled() {
            eprintln!(
                "[PHASE] {:<32} {:>8.2} ms ({} bytes)",
                "parse",
                elapsed.as_secs_f64() * 1000.0,
                text.len()
            );
        }
        let mut analysis = crate::util::timings::phase("build()", || builder::build_as_read(&read, text.as_bytes()));
        analysis.set_origin(path.as_deref());
        let stable_outline =
            crate::util::timings::phase("stable_outline", || StableOutline::from_analysis(&analysis));
        let analysis = Arc::new(analysis);
        let baseline_surface = BuiltSurface::of(&analysis);
        Some(Document {
            text,
            tree: read.tree,
            analysis,
            stable_outline,
            language: "perl",
            baseline_surface,
            path,
            canonical_path: Default::default(),
            cursor: Default::default(),
        })
    }

    /// Take over `read`, the same text read with other prototypes.
    pub(crate) fn take_reading(&mut self, read: Document) {
        self.tree = read.tree;
        self.analysis = read.analysis;
        self.baseline_surface = read.baseline_surface;
        self.stable_outline.update(&self.analysis, &self.text);
    }

    /// Debounced-rebuild FAST path for a keystroke: reparse the tree + swap
    /// text, WITHOUT the expensive `FileAnalysis` rebuild (macro gather/
    /// expand/extract — ~0.7s on a big macro-heavy C file). Position features
    /// stay live on the fresh tree/text; the caller debounces
    /// `rebuild_analysis` so typing doesn't pay the rebuild per keystroke.
    /// No-op for a synchronous-rebuild language (its build is cheap — it
    /// uses the synchronous `update`).
    pub fn update_text_only(&mut self, new_text: String) {
        if crate::build::language_driver::LanguageRegistry::caps(self.language)
            .synchronous_rebuild
        {
            return;
        }
        let reg = crate::build::language_driver::LanguageRegistry::compiled();
        if let Some(driver) = reg.for_id(self.language) {
            let mut parser = driver.make_parser();
            if let Some(tree) = parser.parse(&new_text, None) {
                self.tree = tree;
            }
            self.cursor.analysis_behind |= self.text != new_text;
            self.text = new_text;
        }
    }

    /// Write back the analysis built off-lock from `text`, a snapshot, +
    /// refresh the outline. Pairs with a `spawn_blocking` rebuild.
    pub fn apply_rebuilt(&mut self, text: &str, analysis: crate::model::file_analysis::FileAnalysis) {
        self.cursor.analysis_behind = self.text != text;
        let analysis = Arc::new(analysis);
        // The build-time Surface record is the hub freshness lane's input;
        // other languages' freshness is the invalidator's disk-side gate.
        if crate::build::language_driver::LanguageRegistry::caps(self.language).hub_enrichment {
            self.baseline_surface = BuiltSurface::of(&analysis);
        }
        self.analysis = analysis;
        self.stable_outline.update(&self.analysis, &self.text);
    }

    pub fn update(&mut self, new_text: String) {
        // Debounced-rebuild languages: full reparse + analyze through the
        // driver (no incremental edit path yet). The reparse/text-swap is
        // exactly `update_text_only`; this just isn't debounced. A
        // synchronous-rebuild language falls through to the incremental
        // edit + immediate rebuild below (the same axis `update_text_only`
        // no-ops on, so the two paths can't disagree).
        if !crate::build::language_driver::LanguageRegistry::caps(self.language)
            .synchronous_rebuild
        {
            self.update_text_only(new_text);
            let reg = crate::build::language_driver::LanguageRegistry::compiled();
            if let Some(driver) = reg.for_id(self.language) {
                self.analysis = Arc::new(driver.analyze_with_path(&self.text, self.path.as_deref()));
                self.cursor.analysis_behind = false;
                self.stable_outline.update(&self.analysis, &self.text);
            }
            return;
        }
        // Diff old vs new to find the changed region, then tell tree-sitter
        // exactly what changed so it can do targeted incremental reparsing.
        // This preserves valid nodes outside the edit, producing much better
        // trees when the user is mid-typing (e.g. `$self->` without finishing).
        let old = self.text.as_bytes();
        let new = new_text.as_bytes();

        // Find common prefix
        let prefix_len = old.iter().zip(new.iter()).take_while(|(a, b)| a == b).count();

        // Find common suffix (not overlapping with prefix)
        let old_remaining = old.len() - prefix_len;
        let new_remaining = new.len() - prefix_len;
        let suffix_len = old[prefix_len..]
            .iter()
            .rev()
            .zip(new[prefix_len..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count()
            .min(old_remaining)
            .min(new_remaining);

        let start_byte = prefix_len;
        let old_end_byte = old.len() - suffix_len;
        let new_end_byte = new.len() - suffix_len;

        if start_byte < old_end_byte || start_byte < new_end_byte {
            let start_position = byte_to_point(old, start_byte);
            let old_end_position = byte_to_point(old, old_end_byte);
            let new_end_position = byte_to_point(new, new_end_byte);

            self.tree.edit(&InputEdit {
                start_byte,
                old_end_byte,
                new_end_byte,
                start_position,
                old_end_position,
                new_end_position,
            });
        }

        let _file = crate::util::timings::current_file_scope(crate::util::slow_files::Work::Reading, self.path.as_deref());
        let mut parser = create_parser();
        let t0 = std::time::Instant::now();
        // What it was read with stands until a publish asks the index again
        // (`OpenDocs::enrich_open`).
        let imported = &self.analysis.prototypes.read_with;
        let Some(read) = builder::parse_as_read(&mut parser, new_text.as_bytes(), Some(&self.tree), imported) else {
            log::warn!("the parser gave up on {} bytes; the document keeps its last analysis", new_text.len());
            self.cursor.analysis_behind = true;
            self.text = new_text;
            return;
        };
        let elapsed = t0.elapsed();
        if elapsed.as_millis() > 100 {
            log::warn!("Slow parse (update): {:?} for {} bytes", elapsed, new_text.len());
        }
        self.text = new_text;
        let mut analysis = builder::build_as_read(&read, self.text.as_bytes());
        self.tree = read.tree;
        analysis.set_origin(self.path.as_deref());
        self.analysis = Arc::new(analysis);
        self.baseline_surface = BuiltSurface::of(&self.analysis);
        self.stable_outline.update(&self.analysis, &self.text);
    }
}

impl StableOutline {
    pub(crate) fn from_analysis(analysis: &FileAnalysis) -> Self {
        let mut outline = StableOutline::default();
        for sym in analysis.symbols().every() {
            match sym.kind {
                SymKind::Package | SymKind::Class => {
                    outline.packages.push((sym.name.clone(), sym.selection_span.start.row));
                }
                SymKind::Sub | SymKind::Method => {
                    outline.subs.push((sym.name.clone(), sym.selection_span.start.row));
                }
                _ => {}
            }
        }
        for imp in &analysis.imports {
            outline.imports.push((imp.module_name.clone(), imp.span.start.row));
        }
        outline
    }

    fn update(&mut self, analysis: &FileAnalysis, source: &str) {
        let current = StableOutline::from_analysis(analysis);

        // For each category: if current parse has >= entries, update.
        // Otherwise keep old entries but validate against source text.
        if current.packages.len() >= self.packages.len() {
            self.packages = current.packages;
        } else {
            self.packages.retain(|(name, line)| {
                source.lines().nth(*line)
                    .map(|l| {
                        let t = l.trim_start();
                        (t.starts_with("package") || t.starts_with("class")) && t.contains(name.as_str())
                    })
                    .unwrap_or(false)
            });
        }

        if current.imports.len() >= self.imports.len() {
            self.imports = current.imports;
        } else {
            self.imports.retain(|(name, line)| {
                source.lines().nth(*line)
                    .map(|l| l.trim_start().starts_with("use") && l.contains(name.as_str()))
                    .unwrap_or(false)
            });
        }

        if current.subs.len() >= self.subs.len() {
            self.subs = current.subs;
        } else {
            self.subs.retain(|(name, line)| {
                source.lines().nth(*line)
                    .map(|l| {
                        let t = l.trim_start();
                        (t.starts_with("sub") || t.starts_with("method")) && t.contains(name.as_str())
                    })
                    .unwrap_or(false)
            });
        }
    }

    /// Get package line ranges for use insertion position fallback.
    /// Returns sorted (name, start_line) pairs.
    pub fn package_lines(&self) -> &[(String, usize)] {
        &self.packages
    }
}

/// Convert a byte offset to a tree-sitter Point (row, column).
fn byte_to_point(source: &[u8], byte_offset: usize) -> Point {
    let mut row = 0;
    let mut col = 0;
    for &b in &source[..byte_offset.min(source.len())] {
        if b == b'\n' {
            row += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    Point::new(row, col)
}

use crate::build::builder::create_parser;

#[cfg(test)]
#[path = "document_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "document_incremental_pkg_test.rs"]
mod incremental_pkg_test;
