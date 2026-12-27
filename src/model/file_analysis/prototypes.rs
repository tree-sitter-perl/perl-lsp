//! What a file says of prototypes: those of its own subs, the calls one
//! could change, and the imported ones it was read with
//! (`docs/adr/reparse-stratification.md`).

use super::*;
use crate::model::conventions::{prototype_is_unary, prototype_slots, prototype_takes_block, prototype_takes_nothing, split_qualified, takes_by_reference, PrototypeSlot, PERL_SPELLINGS};

/// A prototype of `name` in `package`, the text between the parentheses.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PrototypeRow {
    pub package: String,
    pub name: String,
    pub prototype: String,
}

/// Every row is off the file as written, before any reparse, so none of it
/// turns on which prototypes the file was read with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrototypeFacts {
    /// The file's subs whose prototype changes how a call of them reads.
    pub declared: Vec<PrototypeRow>,
    /// The calls another file's prototype could change, by the package they
    /// are written in.
    pub calls: Vec<PackageCalls>,
    /// The imported prototypes this analysis was read with, sorted. `package`
    /// is the caller's and `name` is as the call writes it.
    pub read_with: Vec<PrototypeRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageCalls {
    pub package: String,
    pub names: Vec<CalledName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalledName {
    pub name: Box<str>,
    pub forms: CallForms,
}

/// What the calls of a name are written with that a prototype may read
/// differently.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallForms(u8);

impl CallForms {
    /// No parentheses, and more to the right than one argument may take.
    pub const OPEN_ENDED: CallForms = CallForms(1);
    /// Braces first.
    pub const BLOCK: CallForms = CallForms(1 << 1);
    /// A whole array or hash.
    pub const CONTAINER: CallForms = CallForms(1 << 2);
    /// A scalar variable.
    pub const SCALAR: CallForms = CallForms(1 << 3);
    /// No parentheses, and first a character that is an operator too (`-1`).
    pub const SIGNED: CallForms = CallForms(1 << 4);

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    fn any(self, of: CallForms) -> bool {
        self.0 & of.0 != 0
    }

    /// Whether a call of these forms may read differently under `prototype`.
    pub fn read_by(self, prototype: &str) -> bool {
        self.any(CallForms::OPEN_ENDED) && prototype_is_unary(prototype)
            || self.any(CallForms::BLOCK) && prototype_takes_block(prototype)
            || self.any(CallForms::SIGNED) && prototype_takes_nothing(prototype)
            || prototype_slots(prototype).iter().any(|slot| match slot {
                PrototypeSlot::Reference => self.any(CallForms::CONTAINER | CallForms::SCALAR),
                PrototypeSlot::ContainerReference => self.any(CallForms::CONTAINER),
                PrototypeSlot::Value | PrototypeSlot::Rest => false,
            })
    }
}

impl std::ops::BitOr for CallForms {
    type Output = CallForms;
    fn bitor(self, other: CallForms) -> CallForms {
        CallForms(self.0 | other.0)
    }
}

impl std::ops::BitOrAssign for CallForms {
    fn bitor_assign(&mut self, other: CallForms) {
        *self = *self | other;
    }
}

/// Whether `prototype` makes any call read differently than without it.
pub fn prototype_changes_calls(prototype: &str) -> bool {
    prototype_is_unary(prototype) || prototype_takes_nothing(prototype) || prototype_takes_block(prototype) || takes_by_reference(prototype)
}

impl PrototypeFacts {
    pub(super) fn heap_bytes(&self) -> usize {
        let rows = |rows: &Vec<PrototypeRow>| {
            rows.capacity() * std::mem::size_of::<PrototypeRow>()
                + rows.iter().map(|r| r.package.capacity() + r.name.capacity() + r.prototype.capacity()).sum::<usize>()
        };
        let calls = self.calls.iter().map(|p| {
            p.package.capacity()
                + p.names.capacity() * std::mem::size_of::<CalledName>()
                + p.names.iter().map(|c| c.name.len()).sum::<usize>()
        });
        rows(&self.declared) + rows(&self.read_with) + self.calls.capacity() * std::mem::size_of::<PackageCalls>() + calls.sum::<usize>()
    }
}

impl FileAnalysis {
    /// The prototypes this file must be read again with: what other files give
    /// the subs it calls, where that is not what it was read with.
    pub fn owed_prototypes(&self, index: &dyn CrossFileLookup, may_have: &dyn Fn(&str) -> bool) -> Option<Vec<PrototypeRow>> {
        let now = self.imported_prototypes(index, may_have);
        (now != self.prototypes.read_with).then_some(now)
    }

    /// The prototypes other files give the subs this file calls, sorted: what
    /// `prototypes.read_with` holds once the file has been read with them.
    /// `may_have` says whether any file gives a sub of that name one.
    fn imported_prototypes(&self, index: &dyn CrossFileLookup, may_have: &dyn Fn(&str) -> bool) -> Vec<PrototypeRow> {
        let mut out = Vec::new();
        let ctx = self.bag_context(Some(index));
        for PackageCalls { package, names } in &self.prototypes.calls {
            for call in names {
                let (owner, leaf) = split_qualified(&call.name, &PERL_SPELLINGS);
                if !may_have(leaf) {
                    continue;
                }
                let declarer = match owner {
                    Some(owner) => Some((owner.to_string(), leaf.to_string())),
                    None => ctx.declarer_of(package, leaf),
                };
                let Some((owner, remote)) = declarer else { continue };
                let files = index.declaring_files(&owner, &remote);
                let stated = files
                    .iter()
                    .find_map(|f| f.analysis.prototypes.declared.iter().find(|d| d.package == owner && d.name == remote));
                if let Some(row) = stated.filter(|row| call.forms.read_by(&row.prototype)) {
                    out.push(PrototypeRow {
                        package: package.clone(),
                        name: call.name.to_string(),
                        prototype: row.prototype.clone(),
                    });
                }
            }
        }
        out.sort_unstable();
        out
    }
}
