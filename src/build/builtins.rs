//! What a language itself declares, as source: its functions, classes and
//! constants in plain files of the language, packed in the binary and
//! unpacked where an editor can open them. The dependency tier reads them
//! like any installed package's (`Lane::Holds`), so nothing past a map's
//! reader knows a name is built in.
//!
//! An archive (`scripts/vendor-php-builtins.php` writes php's) is a header
//! line, a line of the language versions it holds, each distinct file once
//! (`file <id> <bytes>`, a line of the classes it declares, `;` and the other
//! names it declares, `;` its methods as `Class.name`, its text), then each version's files (`version <v>`, `<id> <path>` lines, a blank line).

use crate::build::dependency_map::HeldName;
use crate::model::file_analysis::{LaterNames, NameTable};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// One language's archive.
pub struct Archive {
    pub lang: &'static str,
    pub packed: &'static [u8],
    /// Its licence, which goes with every copy.
    pub license: &'static str,
}

/// One version's files on disk.
pub struct Unpacked {
    /// The directory that holds them.
    pub dir: PathBuf,
    /// The list of their names, written last: while it carries its stamp,
    /// the directory is whole and this binary's.
    pub index: PathBuf,
    /// The files, and what each declares.
    pub files: Vec<PathBuf>,
    pub names: Vec<HeldName>,
    /// What only a newer version of the language declares.
    pub later: LaterNames,
}

/// The tables a list of names is in, `;` between them.
const TABLES: [NameTable; 3] = [NameTable::Class, NameTable::Function, NameTable::Constant];

/// Each name `lists` spells, with its table. `None` when a list is missing.
fn listed(lists: &str) -> Option<Vec<(&str, NameTable)>> {
    let mut lists = lists.split(';');
    let mut names = Vec::new();
    for table in TABLES {
        names.extend(lists.next()?.split(' ').filter(|n| !n.is_empty()).map(|n| (n, table)));
    }
    Some(names)
}

/// The methods `lists` spells past its tables, each as `Class.name`.
fn methods(lists: &str) -> impl Iterator<Item = &str> {
    lists.split(';').nth(TABLES.len()).unwrap_or_default().split(' ').filter(|m| !m.is_empty())
}

const INDEX: &str = "names";

/// How long an unpacking may be under way before what it left is another
/// process's litter.
const ABANDONED: std::time::Duration = std::time::Duration::from_secs(600);

impl Archive {
    /// The files of the newest version held that is not past `asked`, the
    /// oldest when all are, the newest when nothing is asked. They live in
    /// `<home>/<lang>/<version>`, one directory a version, replaced whole
    /// when the binary brings others: nothing older is left behind.
    pub fn unpacked(&self, home: &Path, asked: Option<(u32, u32)>) -> std::io::Result<Unpacked> {
        let version = self.version_for(asked)?;
        let shelf = home.join(self.lang);
        let dir = shelf.join(&version);
        if let Some(held) = held(&dir) {
            return Ok(held);
        }
        crate::util::timings::phase("builtins::unpack", || {
            clear_others(&shelf);
            let fresh = shelf.join(format!(".{version}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&fresh);
            self.write(&version, &fresh)?;
            let _ = std::fs::remove_dir_all(&dir);
            let moved = std::fs::rename(&fresh, &dir);
            let _ = std::fs::remove_dir_all(&fresh);
            // Another process may have put the same files there first.
            held(&dir).ok_or_else(|| moved.err().unwrap_or_else(|| broken("the files did not land")))
        })
    }

    fn reader(&self) -> std::io::Result<impl Read> {
        zstd::stream::read::Decoder::new(self.packed)
    }

    fn version_for(&self, asked: Option<(u32, u32)>) -> std::io::Result<String> {
        let mut head = Vec::new();
        for byte in std::io::BufReader::new(self.reader()?).bytes() {
            head.push(byte?);
            if head.iter().filter(|b| **b == b'\n').count() == 2 {
                break;
            }
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let versions: Vec<&str> = head.lines().nth(1).unwrap_or_default().split(' ').collect();
        let fits = |v: &&&str| asked.is_none_or(|asked| numbers(v).is_some_and(|v| v <= asked));
        let picked = versions.iter().rev().find(fits).or(versions.first());
        picked.filter(|v| !v.is_empty()).map(|v| v.to_string()).ok_or_else(|| broken("no versions"))
    }

    /// Write `version`'s files under `dir`, the list of their names last.
    fn write(&self, version: &str, dir: &Path) -> std::io::Result<()> {
        let mut text = Vec::new();
        self.reader()?.read_to_end(&mut text)?;
        let text = String::from_utf8(text).map_err(|_| broken("not UTF-8"))?;
        let mut rest = text.splitn(3, '\n').nth(2).ok_or_else(|| broken("no header"))?;
        let mut files: HashMap<&str, (&str, &str)> = HashMap::new();
        while let Some((id, bytes, after)) = file_header(rest) {
            let (names, after) = after.split_once('\n').ok_or_else(|| broken("a file without names"))?;
            let source = after.get(..bytes).ok_or_else(|| broken("a file cut short"))?;
            files.insert(id, (names, source));
            rest = after.get(bytes + 1..).unwrap_or_default();
        }
        let mut index = format!("{}\n", crate::util::cache_epochs::BUILTINS);
        let mut rows = rest.lines().skip_while(|l| l.strip_prefix("version ") != Some(version)).skip(1);
        let (mut have, mut runs) = (std::collections::HashSet::new(), std::collections::HashSet::new());
        for row in rows.by_ref().take_while(|l| !l.is_empty()) {
            let (id, rel) = row.split_once(' ').ok_or_else(|| broken("a version row without a path"))?;
            let (names, source) = files.get(id).ok_or_else(|| broken("a version row without its file"))?;
            let path = dir.join(rel);
            std::fs::create_dir_all(rel.rsplit_once('/').map_or(dir.to_path_buf(), |(folder, _)| dir.join(folder)))?;
            std::fs::write(&path, source)?;
            let tables: Vec<&str> = names.split(';').take(TABLES.len()).collect();
            index.push_str(&format!("{rel}\t{}\n", tables.join(";")));
            have.extend(listed(names).unwrap_or_default());
            runs.extend(methods(names));
        }
        // The versions stand oldest first.
        let (mut later, mut later_methods) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new());
        for (names, _) in rows.filter_map(|row| files.get(row.split_once(' ')?.0)) {
            later.extend(listed(names).unwrap_or_default().into_iter().filter(|n| !have.contains(n)).map(|(n, t)| (t as u8, n)));
            later_methods.extend(methods(names).filter(|m| !runs.contains(m)));
        }
        let later = TABLES.map(|t| later.iter().filter(|(of, _)| *of == t as u8).map(|(_, n)| *n).collect::<Vec<_>>().join(" "));
        index.push_str(&format!("\t{};{}\n", later.join(";"), later_methods.into_iter().collect::<Vec<_>>().join(" ")));
        std::fs::write(dir.join("LICENSE"), self.license)?;
        std::fs::write(dir.join(INDEX), index)
    }
}

/// `file <id> <bytes>`, and what follows its line.
fn file_header(text: &str) -> Option<(&str, usize, &str)> {
    let (line, after) = text.strip_prefix("file ")?.split_once('\n')?;
    let (id, bytes) = line.split_once(' ')?;
    Some((id, bytes.parse().ok()?, after))
}

/// What `dir` holds, when this binary's archive wrote it.
fn held(dir: &Path) -> Option<Unpacked> {
    let index = dir.join(INDEX);
    let text = crate::util::text::read_source(&index).ok()?;
    let rows = text.strip_prefix(crate::util::cache_epochs::BUILTINS)?.strip_prefix('\n')?;
    let (mut files, mut names, mut later) = (Vec::new(), Vec::new(), None);
    for (rel, lists) in rows.lines().filter_map(|l| l.split_once('\t')) {
        let declared = listed(lists)?.into_iter().map(|(n, table)| (n.to_string(), table));
        // The row of no file.
        if rel.is_empty() {
            let of_class = |m: &str| m.split_once('.').map(|(class, name)| (class.to_string(), name.to_string()));
            later = Some(LaterNames { names: declared.collect(), methods: methods(lists).filter_map(of_class).collect() });
            continue;
        }
        let file = files.len() as u32;
        files.push(dir.join(rel));
        names.extend(declared.map(|(name, table)| HeldName { name, file, table }));
    }
    Some(Unpacked { dir: dir.to_path_buf(), index, files, names, later: later? })
}

/// Drop what another binary's archive unpacked, and what a process that died
/// unpacking left.
fn clear_others(shelf: &Path) {
    for entry in std::fs::read_dir(shelf).into_iter().flatten().flatten() {
        let unfinished = entry.file_name().to_string_lossy().starts_with('.');
        let age = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        let stale = match unfinished {
            true => age.is_some_and(|a| a > ABANDONED),
            false => held(&entry.path()).is_none(),
        };
        if stale {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// `8.3` as numbers.
fn numbers(version: &str) -> Option<(u32, u32)> {
    let (major, minor) = version.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

fn broken(what: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, format!("built-ins archive: {what}"))
}

#[cfg(test)]
#[path = "builtins_tests.rs"]
mod tests;
