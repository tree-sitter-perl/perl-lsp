//! A set of classes many answers share, and the sweep memo of the families.
use super::*;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock, RwLock};

/// A set of classes, sorted. Cloning shares it, and its hash is kept, so N
/// targets of one family cost its classes once, as a set and as a key.
#[derive(Clone)]
pub struct ClassSet(Arc<Classes>);

struct Classes {
    sorted: Vec<String>,
    hash: u64,
}

impl ClassSet {
    pub fn contains(&self, class: &str) -> bool {
        self.0.sorted.binary_search_by(|c| c.as_str().cmp(class)).is_ok()
    }

    pub fn iter(&self) -> impl Iterator<Item = &String> {
        self.0.sorted.iter()
    }

    pub fn len(&self) -> usize {
        self.0.sorted.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.sorted.is_empty()
    }

    /// These classes and `other`'s: `other` itself when it holds them all.
    pub fn union(&self, other: &ClassSet) -> ClassSet {
        if self.iter().all(|c| other.contains(c)) {
            return other.clone();
        }
        self.iter().chain(other.iter()).cloned().collect()
    }
}

impl FromIterator<String> for ClassSet {
    fn from_iter<I: IntoIterator<Item = String>>(classes: I) -> Self {
        let mut sorted: Vec<String> = classes.into_iter().collect();
        sorted.sort_unstable();
        sorted.dedup();
        let mut h = std::hash::DefaultHasher::new();
        sorted.hash(&mut h);
        ClassSet(Arc::new(Classes { sorted, hash: h.finish() }))
    }
}

impl Default for ClassSet {
    fn default() -> Self {
        static EMPTY: OnceLock<ClassSet> = OnceLock::new();
        EMPTY.get_or_init(|| std::iter::empty().collect()).clone()
    }
}

impl std::fmt::Debug for ClassSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.sorted.fmt(f)
    }
}

impl PartialEq for ClassSet {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || (self.0.hash == other.0.hash && self.0.sorted == other.0.sorted)
    }
}

impl Eq for ClassSet {}

impl Hash for ClassSet {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash.hash(state);
    }
}

/// Which classes around a root its family is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Family {
    /// The root and what inherits from it.
    Owned,
    /// Those, and every class a descendant also inherits from
    /// (`dispatch_participants`).
    Dispatch,
}

type FamilyKey = (usize, u64, Family, String);

static SWEEP_FAMILIES: RwLock<Option<dashmap::DashMap<FamilyKey, ClassSet>>> = RwLock::new(None);

/// The families a whole-index batch sweep has worked out, for its life:
/// every member a class declares asks for the class's family again. Holds
/// each class once per ancestor it has, at most. Closed (the default), a
/// family is worked out per ask.
pub struct SweepFamilies(());

impl SweepFamilies {
    pub fn open() -> Self {
        if let Ok(mut slot) = SWEEP_FAMILIES.write() {
            *slot = Some(dashmap::DashMap::new());
        }
        SweepFamilies(())
    }

    pub(super) fn shared(
        root: &str,
        family: Family,
        module_index: Option<&dyn CrossFileLookup>,
        work_out: impl FnOnce() -> ClassSet,
    ) -> ClassSet {
        let counted = |classes: ClassSet| {
            crate::util::ghost_stats::add_n("rows.classes", classes.len() as u64);
            classes
        };
        let slot = SWEEP_FAMILIES.read().ok();
        let Some((memo, idx)) = slot.as_ref().and_then(|s| s.as_ref()).zip(module_index) else {
            return counted(work_out());
        };
        let key = |identity: usize| (identity, idx.resolution_epoch(), family, root.to_string());
        // Askers who agree on the root share its family when they agree on
        // every class in it; else each keeps its own.
        let (agreed, own) = (idx.ancestry_identity(root), idx.identity());
        if let Some(hit) = memo.get(&key(own)).or_else(|| memo.get(&key(agreed))) {
            return hit.value().clone();
        }
        let classes = counted(work_out());
        let shared = classes.iter().all(|c| idx.ancestry_identity(c) == agreed);
        memo.insert(key(if shared { agreed } else { own }), classes.clone());
        classes
    }
}

impl Drop for SweepFamilies {
    fn drop(&mut self) {
        if let Ok(mut slot) = SWEEP_FAMILIES.write() {
            *slot = None;
        }
    }
}
