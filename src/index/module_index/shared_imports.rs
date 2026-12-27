//! What the project's `use` lines bring into each package, whichever file
//! writes them: `use POSIX;` in one file of a package is `floor` for every
//! file that fills it.
//!
//! Lives on the load graph, whose files it is read from and which says whose
//! `main` a file shares.

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;

use crate::model::file_analysis::{CachedModule, CrossFileLookup, Import, ScopedImport, SharedImport};

#[derive(Default)]
pub(super) struct SharedImports {
    packages: HashMap<String, PackageImports>,
}

/// One package's distinct `use` statements, each with the files that write
/// it and which of the file's lines it is, the last. Hundreds of files of one
/// package say `use strict;`.
#[derive(Default)]
struct PackageImports {
    rows: Vec<(Import, Vec<(u32, u32)>)>,
    /// name → the rows that bring it, as of the index epoch it was read at: a
    /// bare `use` brings what its module exports, which another file decides.
    by_name: DashMap<String, (u64, Arc<[(u32, SharedImport)]>)>,
}

impl SharedImports {
    /// Read off `files`, whose positions are the ids the graph knows them by.
    pub(super) fn of(files: &[Arc<CachedModule>]) -> SharedImports {
        let mut packages: HashMap<String, PackageImports> = HashMap::new();
        let mut known = HashMap::new();
        for (id, file) in files.iter().enumerate() {
            for (line, import) in file.analysis.imports.iter().enumerate().filter(|(_, i)| !i.empty_import) {
                let rows = &mut match packages.get_mut(&import.package) {
                    Some(p) => p,
                    None => packages.entry(import.package.clone()).or_default(),
                }
                .rows;
                let row = *known.entry((import.package.as_str(), import.brings())).or_insert_with(|| {
                    rows.push((import.clone(), Vec::new()));
                    rows.len() - 1
                });
                let writers = &mut rows[row].1;
                match writers.last_mut() {
                    Some(last) if last.0 == id as u32 => last.1 = line as u32,
                    _ => writers.push((id as u32, line as u32)),
                }
            }
        }
        SharedImports { packages }
    }

    /// What `name` is in `package` by a `use` in a file `counts` takes: the
    /// first file in path order, and the last of its lines, as Perl runs them.
    pub(super) fn bring(
        &self,
        package: &str,
        name: &str,
        index: &dyn CrossFileLookup,
        counts: impl Fn(u32) -> bool,
    ) -> Option<SharedImport> {
        let imports = self.packages.get(package)?;
        let epoch = index.resolution_epoch();
        let held = imports.by_name.get(name).filter(|held| held.0 == epoch).map(|held| Arc::clone(&held.1));
        let bringing = held.unwrap_or_else(|| {
            let read: Arc<[(u32, SharedImport)]> = imports
                .rows
                .iter()
                .enumerate()
                .filter_map(|(row, (import, _))| Some((row as u32, ScopedImport::of(import).shared(name, index)?)))
                .collect();
            imports.by_name.insert(name.to_string(), (epoch, Arc::clone(&read)));
            read
        });
        let written = |row: u32| imports.rows[row as usize].1.iter().find(|(file, _)| counts(*file));
        bringing
            .iter()
            .filter_map(|(row, shared)| written(*row).map(|&(file, line)| ((file, std::cmp::Reverse(line)), shared)))
            .min_by_key(|(at, _)| *at)
            .map(|(_, shared)| shared.clone())
    }
}
