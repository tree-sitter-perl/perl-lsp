//! Reading files again when the prototypes other files give the subs they
//! call are not the ones they were read with
//! (`docs/adr/reparse-stratification.md`). Runs on the resolver thread
//! while nothing is asked, off what `Rereads` was told moved.

use super::*;
use crate::index::module_index::rereads::{Moved, Reread};
use crate::index::module_index::ModuleIndex;
use crate::model::conventions::{split_qualified, PERL_SPELLINGS};
use crate::model::file_analysis::{CrossFileLookup, FileAnalysis, FileRole, Residency};
use crate::model::surface::Surface;
use crate::util::canonical_path::CanonicalPath;
use std::collections::{HashMap, HashSet};

pub(super) struct Rereader {
    core: Arc<IndexCore>,
    /// The thread's own view of the core, which a file's names are asked
    /// through.
    idx: ModuleIndex,
    /// The names of the subs each file gives a prototype.
    declares: HashMap<CanonicalPath, Vec<String>>,
    /// Those names, with how many files give each one.
    named: HashMap<String, usize>,
    /// The files that call one of those names or were read with a prototype:
    /// all that another file's move can make owe a reading.
    callers: HashSet<CanonicalPath>,
}

/// A file read again.
struct Read {
    held: Arc<CachedModule>,
    role: FileRole,
    whole: FileAnalysis,
    stamp: (i64, i64),
    /// What its row holds. `None` with no store to put it in.
    row: Option<Row>,
}

struct Row {
    blob: module_cache::EncodedAnalysis,
    seeds: crate::model::file_analysis::RowSeeds,
    surface: Surface,
}

/// The tag of the rows a file of `role` is saved among.
fn row_source(role: FileRole) -> &'static str {
    match role {
        FileRole::Workspace => "workspace",
        FileRole::Dependency => module_cache::DEPENDENCY_SOURCE,
    }
}

impl Rereader {
    pub(super) fn new(core: Arc<IndexCore>) -> Self {
        let idx = ModuleIndex::from_core(Arc::clone(&core));
        Rereader { core, idx, declares: HashMap::new(), named: HashMap::new(), callers: HashSet::new() }
    }

    /// Find what the files that moved make owe a reading, then read some of
    /// what is owed. How many files were replaced.
    pub(super) fn step(&mut self, conn: Option<&rusqlite::Connection>) -> usize {
        match self.core.take_moved() {
            Moved::Every => {
                let every = self.held_files().into_iter().map(|m| (m.path.clone(), true)).collect();
                self.find_due(every);
            }
            Moved::These(moved) if !moved.is_empty() => self.find_due(moved),
            Moved::These(_) => {}
        }
        // Whole analyses wait for their row, so a slice is what is held at once.
        let due = self.core.queue.rereads.take_due(parse_pool().current_num_threads() * 2);
        if due.is_empty() {
            return 0;
        }
        crate::util::ghost_stats::timed("reread.slice", || self.read_again(due, conn))
    }

    fn held_files(&self) -> Vec<Arc<CachedModule>> {
        let mut held = Vec::new();
        CrossFileLookup::for_each_cached_file(&self.idx, &mut |m| held.push(Arc::clone(m)));
        held
    }

    fn held(&self, path: &CanonicalPath) -> Option<Arc<CachedModule>> {
        self.core.all_files.get(path).map(|m| Arc::clone(&m))
    }

    fn find_due(&mut self, moved: HashMap<CanonicalPath, bool>) {
        let mut newly_named = false;
        for path in moved.keys() {
            let held = self.held(path);
            newly_named |= self.set_declared(path, held.as_deref());
        }
        // A name's first prototype makes callers of files that did not move.
        let looked_at = if newly_named { self.held_files() } else { moved.keys().filter_map(|p| self.held(p)).collect() };
        for m in &looked_at {
            match self.can_owe(&m.analysis) {
                true => self.callers.insert(m.path.clone()),
                false => self.callers.remove(&m.path),
            };
        }
        for path in moved.keys() {
            if self.held(path).is_none() {
                self.callers.remove(path);
                self.core.queue.rereads.set_due(path, None);
            }
        }
        let ask: Vec<&CanonicalPath> = match moved.values().any(|says_other| *says_other) {
            true => self.callers.iter().collect(),
            false => moved.keys().filter(|p| self.callers.contains(*p)).collect(),
        };
        crate::util::ghost_stats::count_by("reread.asked", ask.len() as u64);
        let _session = crate::model::witnesses::ResolutionSession::enter(Some(&self.idx));
        crate::util::ghost_stats::timed("reread.ask", || {
            for path in ask {
                let Some(held) = self.held(path) else { continue };
                let owed = held.analysis.owed_prototypes(&self.idx, &|name| self.named.contains_key(name));
                self.core.queue.rereads.set_due(path, owed.map(|prototypes| Reread { held, prototypes }));
            }
        });
    }

    /// Record the names `held` gives a prototype; whether one is the first
    /// of its name.
    fn set_declared(&mut self, path: &CanonicalPath, held: Option<&CachedModule>) -> bool {
        for name in self.declares.remove(path).unwrap_or_default() {
            if let Some(n) = self.named.get_mut(&name) {
                *n -= 1;
                if *n == 0 {
                    self.named.remove(&name);
                }
            }
        }
        let names: Vec<String> =
            held.map_or_else(Vec::new, |m| m.analysis.prototypes.declared.iter().map(|d| d.name.clone()).collect());
        let mut first = false;
        for name in &names {
            let n = self.named.entry(name.clone()).or_default();
            *n += 1;
            first |= *n == 1;
        }
        if !names.is_empty() {
            self.declares.insert(path.clone(), names);
        }
        first
    }

    fn can_owe(&self, fa: &FileAnalysis) -> bool {
        !fa.prototypes.read_with.is_empty()
            || fa
                .prototypes
                .calls
                .iter()
                .flat_map(|p| &p.names)
                .any(|c| self.named.contains_key(split_qualified(&c.name, &PERL_SPELLINGS).1))
    }

    fn read_again(&self, due: Vec<Reread>, conn: Option<&rusqlite::Connection>) -> usize {
        use rayon::prelude::*;
        let due: Vec<(FileRole, Reread)> = due.into_iter().filter_map(|r| Some((self.core.records.role_of(&r.held.path)?, r))).collect();
        let store = conn.is_some();
        let read: Vec<Read> = parse_pool().install(|| due.into_par_iter().filter_map(|(role, r)| read_one(r, role, store)).collect());
        read.into_iter().filter_map(|r| self.replace(r, conn)).count()
    }

    /// Save a reading, then hold it in place of the one before, as the front
    /// door or the tier that holds the file does.
    fn replace(&self, read: Read, conn: Option<&rusqlite::Connection>) -> Option<()> {
        let Read { held, role, whole, stamp, row } = read;
        let path = &held.path;
        let mut asks = Vec::new();
        let replaced = self.core.replacing(&held, || {
            let persisted = row.is_some();
            let surface = conn.zip(row).map(|(conn, Row { blob, seeds, surface })| {
                let name = path.to_string_lossy();
                let row = module_cache::PersistedGeneration {
                    module_name: &name,
                    path,
                    include_closure: &whole.pack.include_closure,
                    blob: &blob,
                    seeds: &seeds,
                    source: row_source(role),
                    stamp,
                    stub: None,
                };
                module_cache::save_generation(conn, &row).unwrap_or_else(|failure| failure.exit());
                surface
            });
            match role {
                FileRole::Workspace => {
                    let level = if persisted { Residency::Skeleton } else { Residency::Whole };
                    let surface = surface.unwrap_or_else(|| Surface::project(&whole));
                    self.idx.replace_reading(path, whole, level, surface);
                }
                FileRole::Dependency => {
                    let whole = Arc::new(CachedModule::new(path.clone(), Arc::new(whole)));
                    self.core.replace_dependency_reading(&whole, persisted, surface);
                    asks = descent(&[whole]);
                }
            }
        });
        self.core.ask(asks);
        replaced.then(|| crate::util::ghost_stats::count("reread.replaced"))
    }
}

/// `None` when the file is not the text held any more: whoever brings the new
/// text (the watcher, the next start) reads that.
fn read_one(due: Reread, role: FileRole, store: bool) -> Option<Read> {
    let Reread { held, prototypes } = due;
    let path = held.path.as_path();
    let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        analyze_stamped(path, || {
            let file = crate::util::timings::current_file_scope(crate::util::slow_files::Work::Reading, Some(path));
            let source = crate::util::text::read_source(path).ok()?;
            let tree = create_parser().parse(&source, None)?;
            Some(crate::build::builder::build_file(&file, &tree, source.as_bytes(), &prototypes))
        })
    }));
    let Ok(read) = read else {
        eprintln!("perl-lsp: panic while reading {} again; its last reading stays", path.display());
        return None;
    };
    let (whole, stamp) = read?;
    let (now, was) = (&whole.prototypes, &held.analysis.prototypes);
    if now.declared != was.declared || now.calls != was.calls {
        return None;
    }
    let row = store.then(|| {
        let depth = module_cache::surface_depth_of_source(row_source(role));
        let (blob, surface) = module_cache::encode_analysis_projected(&whole, depth)?;
        Some(Row { blob, seeds: whole.row_seeds()?, surface })
    });
    Some(Read { held, role, whole, stamp, row: row.flatten() })
}
