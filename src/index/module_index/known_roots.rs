//! The directories a load of a module may start from: the map's search roots
//! (`@INC`, the project's `lib/`) and every directory a project file names
//! with `use lib`. A project file hides an installed module only when it sits
//! at the module's path under one of them: `t/old/Class/DBI.pm` with nobody
//! naming `t/old` is a file `require Class::DBI` never finds.
//!
//! A root can become known after the files under it were registered (the walk
//! is parallel, and any later file may say `use lib 't/old'`), so each root
//! keeps the names whose answer it decides, and a root that comes or goes
//! hands them back to be derived again.

use crate::model::conventions::conventions_of;
use crate::model::file_analysis::FileAnalysis;
use crate::util::canonical_path::CanonicalPath;
use dashmap::DashMap;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(crate) struct KnownRoots {
    /// The directories each project file names, for the inverse. Only files
    /// that name one are here.
    named_by: DashMap<CanonicalPath, Vec<PathBuf>>,
    /// How many project files name each directory.
    named: DashMap<PathBuf, usize>,
    /// The names a project file under each root loads as, known or not. One
    /// root and one name spell one path, so an entry has one file behind it.
    names: DashMap<PathBuf, HashSet<String>>,
}

impl KnownRoots {
    pub(crate) fn is_named(&self, root: &Path) -> bool {
        self.named.contains_key(root)
    }

    /// The names decided by whether `root` is known.
    pub(crate) fn names_under(&self, root: &Path) -> Vec<String> {
        self.names.get(root).map(|n| n.iter().cloned().collect()).unwrap_or_default()
    }

    /// A project file declaring `names` is registered, over what an earlier
    /// registration of it declared (`before`). Returns the roots its
    /// `use lib` lines made known or unknown.
    pub(crate) fn register(
        &self,
        path: &CanonicalPath,
        analysis: &FileAnalysis,
        names: &[(String, bool)],
        before: &[(String, bool)],
        workspace: Option<&Path>,
    ) -> Vec<PathBuf> {
        let identity = conventions_of(&analysis.language).file_identity;
        for (name, _) in before {
            self.unfile(identity.load_root(path, name), name);
        }
        for (name, _) in names {
            if let Some(root) = identity.load_root(path, name) {
                self.names.entry(root.to_path_buf()).or_default().insert(name.clone());
            }
        }
        // A directory that isn't there holds no file, and a computed
        // argument spells no directory: both drop out here.
        let mut libs: Vec<PathBuf> =
            analysis.lib_dirs(workspace, path.parent()).filter(|d| d.is_dir()).map(CanonicalPath::resolve).map(CanonicalPath::into_path_buf).collect();
        libs.sort();
        libs.dedup();
        self.rename_libs(path, libs)
    }

    /// `register`'s inverse, for a file that leaves the project.
    pub(crate) fn forget(&self, path: &CanonicalPath, language: &str, names: &[(String, bool)]) -> Vec<PathBuf> {
        let identity = conventions_of(language).file_identity;
        for (name, _) in names {
            self.unfile(identity.load_root(path, name), name);
        }
        self.rename_libs(path, Vec::new())
    }

    fn unfile(&self, root: Option<&Path>, name: &str) {
        let Some(root) = root else { return };
        if let Some(mut held) = self.names.get_mut(root) {
            held.remove(name);
        }
        self.names.remove_if(root, |_, held| held.is_empty());
    }

    fn rename_libs(&self, path: &CanonicalPath, now: Vec<PathBuf>) -> Vec<PathBuf> {
        let before = if now.is_empty() {
            self.named_by.remove(path).map(|(_, dirs)| dirs)
        } else {
            self.named_by.insert(path.clone(), now.clone())
        }
        .unwrap_or_default();
        let mut moved = Vec::new();
        for dir in now.iter().filter(|d| !before.contains(d)) {
            let mut files = self.named.entry(dir.clone()).or_default();
            *files += 1;
            if *files == 1 {
                moved.push(dir.clone());
            }
        }
        for dir in before.iter().filter(|d| !now.contains(d)) {
            if let Some(mut files) = self.named.get_mut(dir) {
                *files -= 1;
            }
            if self.named.remove_if(dir, |_, files| *files == 0).is_some() {
                moved.push(dir.clone());
            }
        }
        moved
    }
}
