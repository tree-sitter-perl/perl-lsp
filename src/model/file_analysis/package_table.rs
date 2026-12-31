//! The package axis: what one file declares about each of its packages, and
//! the parent links read both ways.
use super::*;
use std::sync::OnceLock;

/// One [`PackageFacts`] per package. The map is private: a reader asks for
/// a package or for a class's children, and a walk over every package is
/// spelled [`every`](Self::every), which
/// `layering_tests::whole_table_reads_are_listed` lists by site.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PackageTable {
    facts: HashMap<String, PackageFacts>,
    /// parent → the packages naming it, sorted. Built on first ask; the
    /// table never changes once built, so it never goes stale.
    #[serde(skip)]
    children: OnceLock<HashMap<String, Vec<String>>>,
}

impl PackageTable {
    pub fn get(&self, package: &str) -> Option<&PackageFacts> {
        self.facts.get(package)
    }

    pub fn contains_key(&self, package: &str) -> bool {
        self.facts.contains_key(package)
    }

    pub fn heap_bytes(&self) -> usize {
        let name = std::mem::size_of::<String>();
        let facts = self.facts.iter().map(|(k, f)| k.capacity() + (f.parents.capacity() + f.forwards.capacity() + f.uses.capacity() + f.requires.capacity()) * name);
        let children = self.children.get().into_iter().flatten().map(|(k, c)| k.capacity() + name + c.capacity() * name);
        self.facts.capacity() * std::mem::size_of::<(String, PackageFacts)>() + facts.sum::<usize>() + children.sum::<usize>()
    }

    /// Every package, in no order.
    pub fn every(&self) -> impl Iterator<Item = (&String, &PackageFacts)> {
        self.facts.iter()
    }

    /// The packages here that name `parent` as a parent, sorted.
    pub fn children_of(&self, parent: &str) -> &[String] {
        self.children
            .get_or_init(|| {
                let mut children: HashMap<String, Vec<String>> = HashMap::new();
                for (package, facts) in &self.facts {
                    for p in &facts.parents {
                        children.entry(p.clone()).or_default().push(package.clone());
                    }
                }
                for c in children.values_mut() {
                    c.sort();
                    c.dedup();
                }
                children
            })
            .get(parent)
            .map_or(&[], Vec::as_slice)
    }
}

impl From<HashMap<String, PackageFacts>> for PackageTable {
    fn from(facts: HashMap<String, PackageFacts>) -> Self {
        PackageTable { facts, children: OnceLock::new() }
    }
}

impl LocalParents for PackageTable {
    fn declared_parents(&self, package: &str) -> &[String] {
        self.get(package).map_or(&[], |f| f.parents.as_slice())
    }
    fn declared_forwards(&self, package: &str) -> &[String] {
        self.get(package).map_or(&[], |f| f.forwards.as_slice())
    }
    fn local_children(&self, parent: &str) -> &[String] {
        self.children_of(parent)
    }
    fn has_dynamic_parents(&self, package: &str) -> bool {
        self.get(package).is_some_and(|f| f.dynamic_parents)
    }
    fn is_role(&self, package: &str) -> bool {
        self.get(package).is_some_and(|f| f.is_role)
    }
    fn is_interface(&self, class: &str) -> bool {
        self.get(class).is_some_and(|f| f.flavor.contains(SymbolFlags::INTERFACE))
    }
}

/// A file's template specializations, `Buf<int>` → `Buf`, read both ways on
/// the same terms as [`PackageTable`].
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Specializations {
    primary: HashMap<String, String>,
    /// primary → its specializations, sorted.
    #[serde(skip)]
    of: OnceLock<HashMap<String, Vec<String>>>,
}

impl Specializations {
    /// Every `(specialization, primary)`, in no order.
    pub fn every(&self) -> impl Iterator<Item = (&String, &String)> {
        self.primary.iter()
    }

    /// The specializations of `primary` here, sorted.
    pub fn of(&self, primary: &str) -> &[String] {
        self.of
            .get_or_init(|| {
                let mut of: HashMap<String, Vec<String>> = HashMap::new();
                for (spec, primary) in &self.primary {
                    of.entry(primary.clone()).or_default().push(spec.clone());
                }
                of.values_mut().for_each(|s| s.sort());
                of
            })
            .get(primary)
            .map_or(&[], Vec::as_slice)
    }

    pub fn heap_bytes(&self) -> usize {
        let pair = std::mem::size_of::<(String, String)>();
        let of = self.of.get().into_iter().flatten().map(|(_, s)| pair + s.capacity() * std::mem::size_of::<String>());
        self.primary.capacity() * pair + of.sum::<usize>()
    }
}

impl FromIterator<(String, String)> for Specializations {
    fn from_iter<I: IntoIterator<Item = (String, String)>>(specs: I) -> Self {
        Specializations { primary: specs.into_iter().collect(), of: OnceLock::new() }
    }
}

/// A parent graph and nothing else, for a test to spell.
#[cfg(test)]
impl From<HashMap<String, Vec<String>>> for PackageTable {
    fn from(parents: HashMap<String, Vec<String>>) -> Self {
        let facts = parents.into_iter().map(|(p, parents)| (p, PackageFacts { parents, ..Default::default() }));
        facts.collect::<HashMap<_, _>>().into()
    }
}
