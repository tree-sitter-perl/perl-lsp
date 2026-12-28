//! The directories a load of a module may start from: the map's search roots
//! (`@INC`, the project's `lib/`) and every directory a project file names
//! with `use lib`. A project file hides an installed module only when it sits
//! at the module's path under one of them: `t/old/Class/DBI.pm` with nobody
//! naming `t/old` is a file `require Class::DBI` never finds.
//!
//! A line may spell its folder in part (`"$Bin/../../Kernel/cpan-lib"`); it
//! names each folder project modules load from that it may be.
//!
//! A root can become known after the files under it were registered (the walk
//! is parallel, and any later file may say `use lib 't/old'`), so each root
//! keeps the names whose answer it decides, and a root that comes or goes
//! hands them back to be derived again. A line in part needs nothing the other
//! way round: whether it names a folder is asked at the read, so a folder that
//! comes after the line is known as soon as it is there.

use super::path_shape::PathShape;
use crate::model::conventions::conventions_of;
use crate::model::file_analysis::{FileAnalysis, LibFolder, StringPattern};
use crate::util::canonical_path::CanonicalPath;
use dashmap::DashMap;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A folder a line spells in part.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Spelled {
    path: StringPattern,
    /// Where a relative one may start; empty for the others, so that every
    /// file with the same line shares one entry.
    from: Vec<PathBuf>,
}

impl Spelled {
    fn new(path: &StringPattern, workspace: Option<&Path>, file_dir: Option<&Path>) -> Spelled {
        let from = if PathShape::of(path).is_relative() {
            workspace.into_iter().chain(file_dir).map(Path::to_path_buf).collect()
        } else {
            Vec::new()
        };
        Spelled { path: path.clone(), from }
    }
}

/// The last component of a path: what both sides of a match are filed under,
/// so that hundreds of scripts naming a folder each are not each compared
/// with every folder. `None` for a last component spelled in part.
type LastName = Option<String>;

fn last_name(dir: &Path) -> LastName {
    dir.file_name().map(|n| n.to_string_lossy().into_owned())
}

#[derive(Default)]
pub(crate) struct KnownRoots {
    /// What each project file names, for the inverse. Only files that name a
    /// folder are here.
    named_by: DashMap<CanonicalPath, Named>,
    /// How many project files name each directory.
    named: DashMap<PathBuf, usize>,
    /// How many project files have each line spelled in part.
    spelled: DashMap<LastName, HashMap<Spelled, (PathShape, usize)>>,
    /// The names a project file under each root loads as, known or not. One
    /// root and one name spell one path, so an entry has one file behind it.
    names: DashMap<LastName, HashMap<PathBuf, HashSet<String>>>,
}

/// What one file's `use lib` lines name.
#[derive(Default, Clone)]
struct Named {
    dirs: Vec<PathBuf>,
    spelled: Vec<Spelled>,
}

impl KnownRoots {
    pub(crate) fn is_named(&self, root: &Path) -> bool {
        self.named.contains_key(root)
            || [last_name(root), None].iter().any(|last| {
                self.spelled.get(last).is_some_and(|lines| {
                    lines.iter().any(|(line, (shape, _))| shape.names_folder(root, &line.from))
                })
            })
    }

    /// The names decided by whether `root` is known.
    pub(crate) fn names_under(&self, root: &Path) -> Vec<String> {
        let held = self.names.get(&last_name(root));
        held.and_then(|roots| roots.get(root).map(|n| n.iter().cloned().collect())).unwrap_or_default()
    }

    /// The folders project modules load from that a line in a file of
    /// `file_dir` may be naming, the nearest to that file first.
    pub(crate) fn spelled_by(&self, path: &StringPattern, workspace: Option<&Path>, file_dir: Option<&Path>) -> Vec<PathBuf> {
        let mut folders = self.folders_of(&Spelled::new(path, workspace, file_dir));
        let shared = |dir: &Path| file_dir.map_or(0, |own| own.components().zip(dir.components()).take_while(|(a, b)| a == b).count());
        folders.sort_by(|a, b| shared(b).cmp(&shared(a)).then_with(|| a.cmp(b)));
        folders
    }

    fn folders_of(&self, line: &Spelled) -> Vec<PathBuf> {
        let shape = PathShape::of(&line.path);
        let named = |roots: &HashMap<PathBuf, HashSet<String>>| -> Vec<PathBuf> {
            roots.keys().filter(|root| shape.names_folder(root, &line.from)).cloned().collect()
        };
        match shape.last().and_then(StringPattern::complete) {
            Some(last) => self.names.get(&Some(last.to_string())).map(|roots| named(&roots)).unwrap_or_default(),
            None => self.names.iter().flat_map(|roots| named(&roots)).collect(),
        }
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
                self.names.entry(last_name(root)).or_default().entry(root.to_path_buf()).or_default().insert(name.clone());
            }
        }
        let mut now = Named::default();
        for folder in analysis.lib_folders(workspace, path.parent()) {
            match folder {
                // A directory that isn't there holds no file.
                LibFolder::At(dir) if !dir.is_dir() => {}
                LibFolder::At(dir) => now.dirs.push(CanonicalPath::resolve(dir).into_path_buf()),
                LibFolder::Spelled(line) => now.spelled.push(Spelled::new(line, workspace, path.parent())),
            }
        }
        now.dirs.sort();
        now.dirs.dedup();
        self.rename_libs(path, now)
    }

    /// `register`'s inverse, for a file that leaves the project.
    pub(crate) fn forget(&self, path: &CanonicalPath, language: &str, names: &[(String, bool)]) -> Vec<PathBuf> {
        let identity = conventions_of(language).file_identity;
        for (name, _) in names {
            self.unfile(identity.load_root(path, name), name);
        }
        self.rename_libs(path, Named::default())
    }

    fn unfile(&self, root: Option<&Path>, name: &str) {
        let Some(root) = root else { return };
        let last = last_name(root);
        if let Some(mut roots) = self.names.get_mut(&last) {
            if let Some(held) = roots.get_mut(root) {
                held.remove(name);
                if held.is_empty() {
                    roots.remove(root);
                }
            }
        }
        self.names.remove_if(&last, |_, roots| roots.is_empty());
    }

    fn rename_libs(&self, path: &CanonicalPath, now: Named) -> Vec<PathBuf> {
        let before = if now.dirs.is_empty() && now.spelled.is_empty() {
            self.named_by.remove(path).map(|(_, named)| named)
        } else {
            self.named_by.insert(path.clone(), now.clone())
        }
        .unwrap_or_default();
        let mut moved = Vec::new();
        for dir in now.dirs.iter().filter(|d| !before.dirs.contains(d)) {
            let mut files = self.named.entry(dir.clone()).or_default();
            *files += 1;
            if *files == 1 {
                moved.push(dir.clone());
            }
        }
        for dir in before.dirs.iter().filter(|d| !now.dirs.contains(d)) {
            if let Some(mut files) = self.named.get_mut(dir) {
                *files -= 1;
            }
            if self.named.remove_if(dir, |_, files| *files == 0).is_some() {
                moved.push(dir.clone());
            }
        }
        for line in now.spelled.iter().filter(|l| !before.spelled.contains(l)) {
            if self.count_line(line, 1) == 1 {
                moved.extend(self.folders_of(line));
            }
        }
        for line in before.spelled.iter().filter(|l| !now.spelled.contains(l)) {
            if self.count_line(line, -1) == 0 {
                moved.extend(self.folders_of(line));
            }
        }
        moved.sort();
        moved.dedup();
        moved
    }

    /// How many files have `line`, after `by` more or fewer do.
    fn count_line(&self, line: &Spelled, by: isize) -> usize {
        let shape = PathShape::of(&line.path);
        let last = shape.last().and_then(StringPattern::complete).map(str::to_string);
        let mut lines = self.spelled.entry(last.clone()).or_default();
        let (_, files) = lines.entry(line.clone()).or_insert((shape, 0));
        *files = files.saturating_add_signed(by);
        let left = *files;
        if left == 0 {
            lines.remove(line);
        }
        drop(lines);
        self.spelled.remove_if(&last, |_, lines| lines.is_empty());
        left
    }
}
