//! Which files declare which names of a package: its callables, and the
//! variables declared for all of it (`use vars`). A variable keeps its sigil,
//! so the two never meet.
//!
//! A package is filled by every file that opens it, and `main` by every file
//! that opens none. `all_defs` answers "which files", which for `main` can be
//! the whole project; this answers "which of them declare `foo`" without
//! reading any.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dashmap::DashMap;

/// One file's shared names by the package they land in: the callables its
/// record files there, what it files nowhere else (`FileEdges::fills`), and
/// the callables it only declares (`FileEdges::bodiless`).
pub(super) type Declared<'r> = BTreeMap<&'r str, [&'r [String]; 3]>;

/// Which files of a name are asked for: a name's definitions answer before
/// the files that only declare it, so the two are never one list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Stating {
    /// A callable with a body, or a variable.
    Defined,
    /// `sub NAME;` alone.
    Bodiless,
}

/// name → the files stating it, as indices into the package's file list.
struct Names {
    files: Vec<PathBuf>,
    defined: HashMap<String, Vec<u32>>,
    bodiless: HashMap<String, Vec<u32>>,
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
    /// `path`'s record went from `before` to `now`; the record itself is
    /// already written.
    pub(super) fn note(&self, path: &Path, before: &Declared, now: &Declared) {
        if before == now {
            return;
        }
        for package in now.keys() {
            let mut files = self.files.entry(package.to_string()).or_default();
            if let Err(at) = files.binary_search_by(|f| f.as_path().cmp(path)) {
                files.insert(at, path.to_path_buf());
            }
        }
        for package in before.keys().filter(|p| !now.contains_key(*p)) {
            if let Some(mut files) = self.files.get_mut(*package) {
                files.retain(|f| f != path);
            }
            self.files.remove_if(*package, |_, files| files.is_empty());
        }
        for package in before.keys().chain(now.keys()) {
            self.names.remove(*package);
        }
    }

    /// The files stating `name` in `package`, in path order. `record`
    /// reads one file's names of the package.
    pub(super) fn stating(&self, how: Stating, package: &str, name: &str, record: impl Fn(&Path, &mut dyn FnMut(Stating, &str))) -> Vec<PathBuf> {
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
                    let (mut defined, mut bodiless) = (HashMap::<String, Vec<u32>>::new(), HashMap::<String, Vec<u32>>::new());
                    for (i, file) in files.iter().enumerate() {
                        record(file, &mut |how, name| {
                            let by_name = match how {
                                Stating::Defined => &mut defined,
                                Stating::Bodiless => &mut bodiless,
                            };
                            by_name.entry(name.to_string()).or_default().push(i as u32)
                        });
                    }
                    Arc::new(Names { files, defined, bodiless })
                });
                Arc::clone(&slot)
            }
        };
        let by_name = match how {
            Stating::Defined => &names.defined,
            Stating::Bodiless => &names.bodiless,
        };
        by_name.get(name).into_iter().flatten().map(|&i| names.files[i as usize].clone()).collect()
    }
}
