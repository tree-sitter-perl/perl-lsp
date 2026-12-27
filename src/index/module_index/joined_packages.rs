//! Which named packages a file with no `package` line runs in.
//!
//! `do` and `require` compile a file in the package they are written in, so
//! `package WebminCore; do "web-lib.pl";` declares every sub of `web-lib.pl`
//! in `WebminCore`, and what `web-lib.pl` loads in turn as well. Its own
//! analysis files those names under `main`, which is all the file says; the
//! load graph knows the rest.

use std::collections::HashMap;
use std::sync::Arc;

use super::load_graph::Loads;

#[derive(Clone, Default)]
pub(super) struct Joins {
    /// file → the packages it joins, sorted.
    packages: HashMap<u32, Vec<Arc<str>>>,
    /// package → the files that join it, sorted.
    files: HashMap<Arc<str>, Vec<u32>>,
}

impl Joins {
    /// `packageless`: whether a file leaves its package to its loader.
    pub(super) fn of(loads: &[Loads], packageless: impl Fn(u32) -> bool) -> Joins {
        let mut joins = Joins::default();
        let mut next: Vec<(u32, Arc<str>)> = loads.iter().flat_map(|l| l.named.iter().cloned()).collect();
        while let Some((file, package)) = next.pop() {
            if !packageless(file) {
                continue;
            }
            let joined = joins.packages.entry(file).or_default();
            let Err(at) = joined.binary_search(&package) else { continue };
            joined.insert(at, Arc::clone(&package));
            joins.files.entry(Arc::clone(&package)).or_default().push(file);
            let from = &loads[file as usize];
            next.extend(from.files.iter().filter(|f| !from.named.iter().any(|(n, _)| n == *f)).map(|&f| (f, Arc::clone(&package))));
        }
        joins.files.values_mut().for_each(|files| files.sort_unstable());
        joins
    }

    pub(super) fn packages_of(&self, file: u32) -> &[Arc<str>] {
        self.packages.get(&file).map_or(&[], Vec::as_slice)
    }

    pub(super) fn files_in(&self, package: &str) -> &[u32] {
        self.files.get(package).map_or(&[], Vec::as_slice)
    }
}
