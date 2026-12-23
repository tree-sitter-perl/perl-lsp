//! Which files declare which names of a package: its callables, and the
//! variables declared for all of it (`use vars`). A variable keeps its sigil,
//! so the two never meet.
//!
//! A package is filled by every file that opens it, and `main` by every file
//! that opens none. `all_defs` answers "which files", which for `main` can be
//! the whole project; this answers "which of them declare `foo`" without
//! reading any.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dashmap::DashMap;

use crate::model::file_analysis::{DeclKind, FileAnalysis, SymKind, SymbolDetail};

/// One file's shared names by the package they land in, sorted by package.
pub(super) type Declared = Vec<(String, Vec<String>)>;

/// What a file declares in `package`.
fn names_in<'d>(declared: &'d Declared, package: &str) -> &'d [String] {
    declared.binary_search_by(|(p, _)| p.as_str().cmp(package)).map_or(&[], |at| &declared[at].1)
}

/// name → the files declaring it, as indices into the package's
/// file list.
struct Names {
    files: Vec<PathBuf>,
    by_name: HashMap<String, Vec<u32>>,
}

#[derive(Default)]
pub(super) struct PackageFill {
    /// package → the files declaring a name in it. Written with each
    /// file's record.
    files: DashMap<String, Vec<PathBuf>>,
    /// package → its names, built from the records the first
    /// time a reader asks and dropped when a file filling the package changes
    /// which names it declares. A bulk index asks nothing, so it builds none:
    /// filing every name of a package once per file that joins it is
    /// quadratic (`stress/shapes` `OnePackage`).
    names: DashMap<String, Arc<Names>>,
}

impl PackageFill {
    /// `analysis`'s shared names, for its record.
    pub(super) fn declared(analysis: &FileAnalysis) -> Declared {
        let mut by_package: std::collections::BTreeMap<&str, std::collections::BTreeSet<&str>> = Default::default();
        let gated = analysis.gated_candidates();
        for s in analysis.symbols().iter().chain(&gated.symbols) {
            let shared = matches!(s.kind, SymKind::Sub | SymKind::Method)
                || matches!(s.detail, SymbolDetail::Variable { decl_kind: DeclKind::PackageWide, .. });
            if let (true, Some(package)) = (shared, s.package.as_deref()) {
                by_package.entry(package).or_default().insert(&s.name);
            }
        }
        by_package.into_iter().map(|(p, names)| (p.to_string(), names.into_iter().map(str::to_string).collect())).collect()
    }

    /// `path`'s record went from `before` to `now`; the record itself is
    /// already written.
    pub(super) fn note(&self, path: &Path, before: &Declared, now: &Declared) {
        if before == now {
            return;
        }
        for (package, _) in now {
            let mut files = self.files.entry(package.clone()).or_default();
            if let Err(at) = files.binary_search_by(|f| f.as_path().cmp(path)) {
                files.insert(at, path.to_path_buf());
            }
        }
        for (package, _) in before.iter().filter(|(p, _)| names_in(now, p).is_empty()) {
            if let Some(mut files) = self.files.get_mut(package) {
                files.retain(|f| f != path);
            }
            self.files.remove_if(package, |_, files| files.is_empty());
        }
        for (package, _) in before.iter().chain(now) {
            self.names.remove(package);
        }
    }

    /// The files declaring `name` in `package`, in path order. `record`
    /// reads one file's names.
    pub(super) fn declaring(&self, package: &str, name: &str, record: impl Fn(&Path, &mut dyn FnMut(&Declared))) -> Vec<PathBuf> {
        let names = match self.names.get(package) {
            Some(names) => Arc::clone(&names),
            None => {
                if !self.files.contains_key(package) {
                    return Vec::new();
                }
                // The entry is held across the build: a record that changes
                // meanwhile waits here and then drops what it made stale.
                let slot = self.names.entry(package.to_string()).or_insert_with(|| {
                    crate::util::ghost_stats::count("package_fill.built");
                    let files = self.files.get(package).map(|f| f.clone()).unwrap_or_default();
                    let mut by_name: HashMap<String, Vec<u32>> = HashMap::new();
                    for (i, file) in files.iter().enumerate() {
                        record(file, &mut |declared| {
                            for name in names_in(declared, package) {
                                by_name.entry(name.clone()).or_default().push(i as u32);
                            }
                        });
                    }
                    Arc::new(Names { files, by_name })
                });
                Arc::clone(&slot)
            }
        };
        names.by_name.get(name).into_iter().flatten().map(|&i| names.files[i as usize].clone()).collect()
    }
}
