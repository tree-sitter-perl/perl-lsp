//! Which files are sure to be in every run that has a given one
//! (`docs/adr/program-boundaries.md` §Surely there).
//!
//! A run is a file it begins at and, for each load that may be passed over or
//! may pick among files, what it did. The rule is proved exact over every run
//! (formalisms `Solver/Loads.lean`, `surely_iff`). That a load is sure to run
//! is read off its text (`LoadRuns`) and is not part of the proof.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock, RwLock};

use crate::model::file_analysis::{LoadRuns, Unseen};

use super::load_graph::Loads;

/// The files of the project one load may run.
#[derive(Clone, PartialEq)]
struct OneOf {
    files: Box<[u32]>,
    /// Or one the project does not hold.
    open: bool,
}

/// What one file is sure to load whenever it runs.
#[derive(Clone, Default, PartialEq)]
pub(super) struct SureLoads {
    /// Per branch, what each of its arms loads; one of the arms always runs.
    /// A load no branch guards is a branch of one arm.
    choices: Vec<Vec<Vec<OneOf>>>,
    /// Some load may run a file the project does not hold.
    open: bool,
}

impl SureLoads {
    /// Whether the file is sure to load one of `files`.
    fn brings(&self, files: &HashSet<u32>, unseen: Unseen) -> bool {
        let one_of_them = |load: &OneOf| (!load.open || unseen == Unseen::LeftOut) && load.files.iter().all(|f| files.contains(f));
        self.choices.iter().any(|arms| arms.iter().all(|loads| loads.iter().any(one_of_them)))
    }
}

/// A file's loads, as they are read.
#[derive(Default)]
pub(super) struct SureLoadsBuilder {
    /// By statement, in order: when it runs, the files it may run, and
    /// whether it may run one the project does not hold.
    loads: Vec<(usize, LoadRuns, Vec<u32>, bool)>,
}

impl SureLoadsBuilder {
    /// The statement `at` may run any of `files`, and where it is `open` one
    /// that is not here.
    pub(super) fn load(&mut self, at: usize, runs: LoadRuns, files: &[u32], open: bool) {
        match self.loads.last_mut() {
            Some((last, _, known, was_open)) if *last == at => {
                known.extend(files);
                *was_open |= open;
            }
            _ => self.loads.push((at, runs, files.to_vec(), open)),
        }
    }

    pub(super) fn finish(self) -> SureLoads {
        let open = self.loads.iter().any(|(.., open)| *open);
        let mut choices: Vec<Vec<Vec<OneOf>>> = Vec::new();
        let mut branches: HashMap<u16, usize> = HashMap::new();
        for (_, runs, mut files, open) in self.loads {
            // One that names no file here says nothing of the ones that are.
            if files.is_empty() {
                continue;
            }
            files.sort_unstable();
            files.dedup();
            let (choice, nth) = match runs {
                LoadRuns::Maybe => continue,
                LoadRuns::Always => {
                    choices.push(vec![Vec::new()]);
                    (choices.len() - 1, 0)
                }
                LoadRuns::OnArm { of, nth, arms } => {
                    let choice = *branches.entry(of).or_insert_with(|| {
                        choices.push(vec![Vec::new(); arms.into()]);
                        choices.len() - 1
                    });
                    (choice, nth.into())
                }
            };
            choices[choice][nth].push(OneOf { files: files.into(), open });
        }
        choices.retain(|arms| arms.iter().all(|loads| !loads.is_empty()));
        SureLoads { choices, open }
    }
}

/// Some files, sorted, and what is said of those that aren't here.
type Asked = (Box<[u32]>, Unseen);

/// The questions one graph was asked. A copy of it is made to change its
/// loads, so it starts with none.
#[derive(Default)]
pub(super) struct SurelyRun {
    /// By the files asked about, those that may run without any of them.
    without: RwLock<HashMap<Asked, Arc<Bits>>>,
    /// file → the files some sure load of which may run it.
    loaders: OnceLock<Vec<Vec<u32>>>,
}

impl Clone for SurelyRun {
    fn clone(&self) -> Self {
        SurelyRun::default()
    }
}

impl SurelyRun {
    /// Whether every run that has `asker` has one of `files`.
    pub(super) fn runs_one_of(&self, asker: u32, mut files: Vec<u32>, unseen: Unseen, loads: &[Loads], starts: impl Fn(u32) -> bool) -> bool {
        files.sort_unstable();
        files.dedup();
        let asked = (files.into_boxed_slice(), unseen);
        if let Some(without) = self.without.read().unwrap_or_else(|e| e.into_inner()).get(&asked) {
            return !without.has(asker);
        }
        let without = Arc::new(crate::util::ghost_stats::timed("load_graph.surely", || {
            let loaders = self.loaders.get_or_init(|| sure_loaders(loads));
            runs_without(&asked, loads, loaders, starts)
        }));
        let sure = !without.has(asker);
        self.without.write().unwrap_or_else(|e| e.into_inner()).insert(asked, without);
        sure
    }
}

fn sure_loaders(loads: &[Loads]) -> Vec<Vec<u32>> {
    let mut out = vec![Vec::new(); loads.len()];
    for (by, l) in loads.iter().enumerate() {
        let files: HashSet<u32> = l.sure.choices.iter().flatten().flatten().flat_map(|one_of| one_of.files.iter().copied()).collect();
        files.into_iter().for_each(|f| out[f as usize].push(by as u32));
    }
    out
}

/// The files some run has while it has none of `files`.
fn runs_without((files, unseen): &Asked, loads: &[Loads], loaders: &[Vec<u32>], starts: impl Fn(u32) -> bool) -> Bits {
    let mut bringing: HashSet<u32> = files.iter().copied().collect();
    // A file sure to load one of them brings it, and so does one sure to
    // load that.
    let mut taken = files.to_vec();
    while let Some(file) = taken.pop() {
        for &by in &loaders[file as usize] {
            if !bringing.contains(&by) && loads[by as usize].sure.brings(&bringing, *unseen) {
                bringing.insert(by);
                taken.push(by);
            }
        }
    }
    let mut without = Bits::of(loads.len());
    let mut next: Vec<u32> = (0..loads.len() as u32).filter(|f| starts(*f) && !bringing.contains(f)).collect();
    next.iter().for_each(|f| without.set(*f));
    while let Some(file) = next.pop() {
        let loads_of = &loads[file as usize];
        if loads_of.sure.open && *unseen == Unseen::MayRun {
            // A file that is not here may load any that is.
            (0..loads.len() as u32).filter(|f| !bringing.contains(f)).for_each(|f| without.set(f));
            return without;
        }
        for &to in &loads_of.files {
            if !bringing.contains(&to) && !without.has(to) {
                without.set(to);
                next.push(to);
            }
        }
    }
    without
}

/// A set of files.
struct Bits(Box<[u64]>);

impl Bits {
    fn of(files: usize) -> Self {
        Bits(vec![0; files.div_ceil(64)].into())
    }

    fn has(&self, file: u32) -> bool {
        self.0[file as usize / 64] >> (file % 64) & 1 == 1
    }

    fn set(&mut self, file: u32) {
        self.0[file as usize / 64] |= 1 << (file % 64);
    }
}
