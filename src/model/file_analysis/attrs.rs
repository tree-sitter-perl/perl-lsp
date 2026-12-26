//! What a file's attribute declarations made (`has size => …`: a constructor
//! key, a slot, an accessor), found by the attribute or by an accessor's name.

use super::*;
use std::sync::OnceLock;

/// The projections in the order they were made. Stored as the plain list.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AttrProjections {
    items: Vec<AttrProjection>,
    #[serde(skip)]
    filed: OnceLock<Filed>,
}

type Member = (String, String);

#[derive(Debug, Clone, Default)]
struct Filed {
    by_attr: HashMap<Member, Vec<u32>>,
    /// The attribute an accessor's name embeds (`has_size`: `size`). One
    /// that embeds none (`predicate => 'is_ready'`) is a method of its own.
    by_accessor: HashMap<Member, u32>,
}

fn member(class: &str, name: &str) -> Member {
    (class.to_string(), name.to_string())
}

impl AttrProjections {
    pub fn push(&mut self, made: AttrProjection) {
        self.filed = OnceLock::new();
        self.items.push(made);
    }

    fn filed(&self) -> &Filed {
        self.filed.get_or_init(|| {
            let mut filed = Filed::default();
            for (i, a) in (0u32..).zip(&self.items) {
                filed.by_attr.entry(member(&a.class, &a.attr)).or_default().push(i);
                if let AttrProjectionKind::Accessor { method, affix: Some(_) } = &a.kind {
                    if a.attr != *method {
                        filed.by_accessor.entry(member(&a.class, method)).or_insert(i);
                    }
                }
            }
            filed
        })
    }

    /// What `class`'s attribute `attr` made.
    pub fn of(&self, class: &str, attr: &str) -> impl Iterator<Item = &AttrProjection> + '_ {
        let ids = self.filed().by_attr.get(&member(class, attr));
        ids.into_iter().flatten().map(|&i| &self.items[i as usize])
    }

    /// Whether `class` keeps `attr` in a slot of the object's own hash.
    pub fn has_slot(&self, class: &str, attr: &str) -> bool {
        self.of(class, attr).any(|a| matches!(a.kind, AttrProjectionKind::InternalKey))
    }

    /// The attribute of `class` whose name `method` embeds.
    pub fn attr_of_accessor(&self, class: &str, method: &str) -> Option<&str> {
        let &i = self.filed().by_accessor.get(&member(class, method))?;
        Some(&self.items[i as usize].attr)
    }

    pub fn heap_bytes(&self) -> usize {
        let key = |(class, name): &Member| class.capacity() + name.capacity();
        let filed = self.filed.get().map_or(0, |f| {
            f.by_attr.iter().map(|(k, ids)| key(k) + ids.capacity() * 4 + std::mem::size_of::<(Member, Vec<u32>)>()).sum::<usize>()
                + f.by_accessor.keys().map(|k| key(k) + std::mem::size_of::<(Member, u32)>()).sum::<usize>()
        });
        self.items.capacity() * std::mem::size_of::<AttrProjection>() + filed
    }
}
