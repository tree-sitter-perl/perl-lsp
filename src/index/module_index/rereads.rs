//! What the resolver thread owes the prototypes files declare: which held
//! files moved since it last looked, and which of them must be read again
//! (`docs/adr/reparse-stratification.md`). A file is read again by the
//! thread's own idle steps (`module_resolver::reread`), so `wait_idle`
//! covers it.

use crate::model::file_analysis::{CachedModule, PrototypeRow};
use crate::util::canonical_path::CanonicalPath;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// The held files that moved since the thread last took them.
pub(crate) enum Moved {
    /// It has taken none yet: every held file.
    Every,
    /// These, each with whether it now says something else to other files.
    These(HashMap<CanonicalPath, bool>),
}

/// A held file to be read again with `prototypes`.
pub(crate) struct Reread {
    /// The copy found owing it. Another copy at the path is newer, and
    /// answers for itself.
    pub(crate) held: Arc<CachedModule>,
    pub(crate) prototypes: Vec<PrototypeRow>,
}

struct State {
    moved: Moved,
    /// Files whose surface moved, until the copy that moved it is held.
    says_other: HashSet<PathBuf>,
    due: BTreeMap<CanonicalPath, Reread>,
}

pub(crate) struct Rereads {
    /// `None` for a language with no prototypes: nothing is noted or owed.
    state: Option<Mutex<State>>,
    /// Bulk walks under way. A file read again before the walk has brought
    /// the modules it names would be read again after it.
    walks: AtomicUsize,
}

impl Rereads {
    pub(crate) fn new(has_prototypes: bool) -> Self {
        let state = State { moved: Moved::Every, says_other: HashSet::new(), due: BTreeMap::new() };
        Rereads { state: has_prototypes.then(|| Mutex::new(state)), walks: AtomicUsize::new(0) }
    }

    /// The copy about to be held at `path` tells other files something else
    /// than the one before it.
    pub(crate) fn says_other(&self, path: &Path) {
        let Some(state) = &self.state else { return };
        let mut state = state.lock().unwrap();
        if matches!(state.moved, Moved::These(_)) {
            state.says_other.insert(path.to_path_buf());
        }
    }

    /// The copy at `path` was replaced, or removed (`gone`). Whether anything
    /// is owed for it now.
    pub(crate) fn note(&self, path: &CanonicalPath, gone: bool) -> bool {
        let Some(state) = &self.state else { return false };
        let mut state = state.lock().unwrap();
        let says_other = state.says_other.remove(path.as_path()) || gone;
        if let Moved::These(moved) = &mut state.moved {
            *moved.entry(path.clone()).or_default() |= says_other;
        }
        self.walks.load(Ordering::Acquire) == 0
    }

    pub(crate) fn owed(&self) -> bool {
        let Some(state) = &self.state else { return false };
        if self.walks.load(Ordering::Acquire) > 0 {
            return false;
        }
        let state = state.lock().unwrap();
        !state.due.is_empty() || !matches!(&state.moved, Moved::These(m) if m.is_empty())
    }

    pub(crate) fn take_moved(&self) -> Moved {
        let nothing = Moved::These(HashMap::new());
        match &self.state {
            Some(state) => std::mem::replace(&mut state.lock().unwrap().moved, nothing),
            None => nothing,
        }
    }

    /// `path` owes this reading, or none.
    pub(crate) fn set_due(&self, path: &CanonicalPath, reread: Option<Reread>) {
        let Some(state) = &self.state else { return };
        let due = &mut state.lock().unwrap().due;
        match reread {
            Some(r) => due.insert(path.clone(), r),
            None => due.remove(path),
        };
    }

    /// Up to `n` of the files to read again.
    pub(crate) fn take_due(&self, n: usize) -> Vec<Reread> {
        let Some(state) = &self.state else { return Vec::new() };
        let due = &mut state.lock().unwrap().due;
        std::iter::from_fn(|| due.pop_first().map(|(_, r)| r)).take(n).collect()
    }

    pub(super) fn walk_started(&self) {
        self.walks.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn walk_ended(&self) {
        self.walks.fetch_sub(1, Ordering::AcqRel);
    }
}
