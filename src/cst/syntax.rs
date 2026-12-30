//! The core syntax tree: one flat preorder array per parse, built by a
//! single `TreeCursor` pass. Design, measurements and the migration plan:
//! `docs/adr/core-syntax-tree.md`.
//!
//! tree-sitter's own navigation is the wrong shape for analysis: `Node::parent`
//! (and the sibling steps, which go through it) descends from the root on
//! every call, linear in each level's width — a flat 750-statement file pays
//! hundreds of sibling steps per climb. Here a node's id is its preorder
//! index, so parent is a load.
//!
//! The preorder IS tree-sitter's descendant order, and start bytes never
//! decrease along it — that is what makes [`Structure::id_of`] a binary
//! search instead of a map.

use super::GrammarKind;
use tree_sitter::{Node, Point};

/// A node's position in its [`SyntaxForest`]: the preorder index in its
/// parse, offset by every parse registered before it, so one id names a node
/// anywhere in the forest and one [`NodeFacts`] covers every parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub(crate) struct NodeId(u32);

impl NodeId {
    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }
}

const NO_PARENT: u32 = u32::MAX;

struct Entry<'t> {
    // The raw node answers everything the entry does not store yet; a field
    // moves here when the readers that need it port, and the node goes when
    // the last raw reader does.
    ts: Node<'t>,
    parent: u32,
    /// One past the last id of the subtree: a subtree is `id..end`.
    end: u32,
    start_byte: u32,
    end_byte: u32,
}

/// Where a node stands among its parent's children.
#[derive(Clone, Copy)]
struct Placed {
    /// How many elements ([`super::NodeExt::elements`]) come before it.
    element: u32,
    /// The field that holds it, 0 for none.
    field: u16,
}

/// The structure of one parse.
pub(crate) struct Structure<'t> {
    /// The forest id of this parse's root.
    base: u32,
    entries: Vec<Entry<'t>>,
    /// Each node's kind id, a column of its own: a kind scan reads two
    /// bytes per node instead of a 48-byte entry.
    kinds: Vec<u16>,
    /// Each node's place among its parent's children, a column of its own:
    /// which element it is and which field holds it, so no reader lists the
    /// children to find out.
    places: Vec<Placed>,
    /// How many parent links were followed (`tree.climbed`).
    climbed: std::cell::Cell<u64>,
    /// The nodes another parse replaces, by local index, ascending: each
    /// with the forest index of the parse that holds its code.
    injections: Vec<(u32, usize)>,
    /// For an injected parse, the host node it stands in for: the host's
    /// forest index and the node's local index there.
    stands_for: Option<(usize, u32)>,
}

impl<'t> Structure<'t> {
    fn build(root: Node<'t>, base: u32) -> Self {
        let mut entries: Vec<Entry<'t>> = Vec::with_capacity(root.descendant_count());
        let mut kinds: Vec<u16> = Vec::with_capacity(root.descendant_count());
        let mut cursor = root.walk();
        // Explicit stack, like every tree pass here: a recursive descent
        // costs one frame per CST level.
        let mut open: Vec<u32> = Vec::new();
        let mut places: Vec<Placed> = Vec::with_capacity(root.descendant_count());
        // Per open node, the elements it has shown so far.
        let mut elements: Vec<u32> = vec![0];
        loop {
            let node = cursor.node();
            if let Some(before) = elements.last_mut() {
                places.push(Placed { element: *before, field: cursor.field_id().map_or(0, |f| f.get()) });
                *before += u32::from(node.is_named() && !super::is_trivia(node));
            }
            entries.push(Entry {
                ts: node,
                parent: open.last().copied().unwrap_or(NO_PARENT),
                end: 0,
                start_byte: node.start_byte() as u32,
                end_byte: node.end_byte() as u32,
            });
            kinds.push(node.kind_id());
            let id = entries.len() - 1;
            if cursor.goto_first_child() {
                open.push(id as u32);
                elements.push(0);
                continue;
            }
            entries[id].end = entries.len() as u32;
            loop {
                if cursor.goto_next_sibling() {
                    break;
                }
                if !cursor.goto_parent() {
                    let climbed = std::cell::Cell::new(0);
                    return Structure { base, entries, kinds, places, climbed, injections: Vec::new(), stands_for: None };
                }
                elements.pop();
                if let Some(closed) = open.pop() {
                    entries[closed as usize].end = entries.len() as u32;
                }
            }
        }
    }

    /// How many nodes the parse has: every id is below it.
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn node(&self, id: NodeId) -> SyntaxNode<'_, 't> {
        SyntaxNode { tree: self, local: id.0 - self.base }
    }

    pub(crate) fn root(&self) -> SyntaxNode<'_, 't> {
        SyntaxNode { tree: self, local: 0 }
    }

    /// The id of a node of THIS parse. `None` for a node of another tree —
    /// identity is checked, never inferred from position, so a zero-width
    /// MISSING node and its same-start neighbours stay distinct.
    fn local_of(&self, node: Node<'t>) -> Option<u32> {
        let start = node.start_byte() as u32;
        let first = self.entries.partition_point(|e| e.start_byte < start);
        let want = node.id();
        self.entries[first..]
            .iter()
            .take_while(|e| e.start_byte == start)
            .position(|e| e.ts.id() == want)
            .map(|i| (first + i) as u32)
    }

    pub(crate) fn lift(&self, node: Node<'t>) -> Option<SyntaxNode<'_, 't>> {
        self.local_of(node).map(|local| SyntaxNode { tree: self, local })
    }

    /// The outermost node spanning exactly `range`: preorder puts a
    /// same-range chain's head first.
    fn local_spanning(&self, range: std::ops::Range<usize>) -> Option<u32> {
        let start = range.start as u32;
        let first = self.entries.partition_point(|e| e.start_byte < start);
        self.entries[first..]
            .iter()
            .take_while(|e| e.start_byte == start)
            .position(|e| e.end_byte as usize == range.end)
            .map(|i| (first + i) as u32)
    }

    /// The smallest node whose range holds `start..end`: the last node to
    /// start at or before `start` (start points never decrease along the
    /// preorder), climbed until it reaches `end`.
    fn local_covering(&self, start: Point, end: Point) -> Option<u32> {
        let mut at = self.entries.partition_point(|e| e.ts.start_position() <= start).checked_sub(1)? as u32;
        loop {
            let e = &self.entries[at as usize];
            if e.ts.end_position() >= end {
                return Some(at);
            }
            if e.parent == NO_PARENT {
                return None;
            }
            at = e.parent;
        }
    }

    /// The injection on the subtree holding local index `local`, if any.
    fn injection_over(&self, local: u32) -> Option<(u32, usize)> {
        let i = self.injections.partition_point(|(at, _)| *at <= local);
        let (at, tree) = *self.injections[..i].last()?;
        (local < self.entries[at as usize].end).then_some((at, tree))
    }
}

impl Drop for Structure<'_> {
    fn drop(&mut self) {
        crate::util::ghost_stats::count_by("tree.climbed", self.climbed.get());
    }
}

/// What a climb out of a node finds, kept for every node the climb passes:
/// many ask from inside one deep expression, and each reads what the one
/// before it found above. An answer depends on what is above the node alone.
pub(crate) struct Climbed<T>(std::cell::RefCell<std::collections::BTreeMap<NodeId, T>>);

impl<T> Default for Climbed<T> {
    fn default() -> Self {
        Climbed(Default::default())
    }
}

impl<T: Clone> Climbed<T> {
    /// The answer at `node`: `at(node, above)`, where `above` is the answer
    /// at its parent, `None` past a parent that `ends` the climb.
    pub(crate) fn from<'a, 't>(
        &self,
        node: SyntaxNode<'a, 't>,
        ends: impl Fn(SyntaxNode<'a, 't>) -> bool,
        at: impl Fn(SyntaxNode<'a, 't>, Option<T>) -> T,
    ) -> T {
        let mut path = Vec::new();
        let mut known = None;
        let mut up = Some(node);
        while let Some(n) = up {
            known = self.0.borrow().get(&n.id()).cloned();
            if known.is_some() {
                break;
            }
            path.push(n);
            up = n.up().filter(|p| !ends(*p));
        }
        for n in path.into_iter().rev() {
            let found = at(n, known.take());
            self.0.borrow_mut().insert(n.id(), found.clone());
            known = Some(found);
        }
        known.expect("the climb starts at a node")
    }

    /// Forgets the answers inside `node`: a construct it states now is
    /// around all of them.
    pub(crate) fn forget_inside(&self, node: SyntaxNode<'_, '_>) {
        let mut kept = self.0.borrow_mut();
        let inside: Vec<NodeId> = kept.range(node.subtree_ids()).map(|(id, _)| *id).collect();
        for id in inside {
            kept.remove(&id);
        }
    }
}

/// A parse that replaces part of another: the code of an `s///e`
/// replacement, which the host parse reads as a string.
pub(crate) struct Injection<'t> {
    /// The forest index of the parse holding the replaced node.
    pub(crate) host: usize,
    /// The replaced node's byte range in the host.
    pub(crate) replaces: std::ops::Range<usize>,
    pub(crate) root: Node<'t>,
}

/// The parses one build reads: a file's main tree plus the trees parsed
/// over its own bytes (`s///e` replacement code). A node is answered by the
/// parse it belongs to, found by identity. Read in file order
/// ([`SyntaxForest::file_nodes_of_kind`]) it is one tree: each injected parse
/// stands where the node it replaces stood.
pub(crate) struct SyntaxForest<'t> {
    trees: Vec<Structure<'t>>,
    /// Where each value asked for ends, and every value it ends with
    /// ([`SyntaxForest::value_end`]).
    ends: std::cell::RefCell<std::collections::HashMap<usize, Point>>,
    /// The nearest node of each kind asked for ([`SyntaxForest::around`]).
    nearest: std::cell::RefCell<std::collections::HashMap<u16, std::rc::Rc<Climbed<Option<NodeId>>>>>,
    /// [`super::declaration_in_force_from`], by each node on the way up.
    pub(super) in_force_from: Climbed<Option<Point>>,
    /// [`super::is_localized`], by each node on the way up.
    pub(super) localized: Climbed<bool>,
}

impl<'t> SyntaxForest<'t> {
    pub(crate) fn new(root: Node<'t>) -> Self {
        Self::with_injections(root, Vec::new())
    }

    /// `injections` in registration order: a host is registered before
    /// anything it hosts.
    pub(crate) fn with_injections(main: Node<'t>, injections: Vec<Injection<'t>>) -> Self {
        let mut trees = vec![Structure::build(main, 0)];
        for inj in injections {
            let base = trees.last().map_or(0, |t| t.base + t.len() as u32);
            let index = trees.len();
            debug_assert!(inj.host < index, "an injection's host registers first");
            let at = trees.get(inj.host).and_then(|h| h.local_spanning(inj.replaces.clone()));
            debug_assert!(at.is_some(), "no node spans the replaced range {:?}", inj.replaces);
            if let Some(at) = at {
                let host = &mut trees[inj.host];
                let pos = host.injections.partition_point(|(a, _)| *a < at);
                host.injections.insert(pos, (at, index));
            }
            let mut tree = Structure::build(inj.root, base);
            tree.stands_for = at.map(|at| (inj.host, at));
            trees.push(tree);
        }
        SyntaxForest { trees, ends: Default::default(), nearest: Default::default(), in_force_from: Default::default(), localized: Default::default() }
    }

    /// How many nodes the forest holds: every id is below it.
    pub(crate) fn len(&self) -> usize {
        self.trees.last().map_or(0, |t| t.base as usize + t.len())
    }

    /// The root of the parse that holds `node`'s code, when another parse
    /// replaces it.
    pub(crate) fn injected_at(&self, node: Node<'t>) -> Option<Node<'t>> {
        let n = self.lift(node)?;
        let (_, tree) = n.tree.injections.iter().find(|(at, _)| *at == n.local)?;
        Some(self.trees[*tree].root().ts())
    }

    /// Whether `node` is inside a node another parse replaces: the host's
    /// reading of text that is really code.
    pub(crate) fn is_replaced(&self, node: Node<'t>) -> bool {
        self.lift(node).is_some_and(|n| n.tree.injection_over(n.local).is_some())
    }

    /// Each injected parse's root with the byte offset of the node it
    /// replaces, in registration order (hosts first).
    pub(crate) fn injections(&self) -> impl Iterator<Item = (Node<'t>, usize)> + '_ {
        self.trees.iter().flat_map(move |h| {
            h.injections.iter().map(move |(at, tree)| {
                (self.trees[*tree].root().ts(), h.entries[*at as usize].start_byte as usize)
            })
        })
    }

    /// Every node whose kind id is in `kinds`, in file order: the main
    /// parse's preorder, with each injected parse standing in for the
    /// subtree it replaces.
    pub(crate) fn file_nodes_of_kind(&self, kinds: &[impl GrammarKind]) -> Vec<SyntaxNode<'_, 't>> {
        let mut out = Vec::new();
        self.scan_in_file_order(0, kinds, &mut out);
        out
    }

    fn scan_in_file_order<'a>(&'a self, tree: usize, kinds: &[impl GrammarKind], out: &mut Vec<SyntaxNode<'a, 't>>) {
        let t = &self.trees[tree];
        let mut injections = t.injections.iter().peekable();
        let mut local = 0u32;
        while (local as usize) < t.len() {
            if let Some(&(at, inner)) = injections.next_if(|(at, _)| *at == local) {
                self.scan_in_file_order(inner, kinds, out);
                local = t.entries[at as usize].end;
                continue;
            }
            if kinds.iter().any(|k| k.id() == t.kinds[local as usize]) {
                out.push(SyntaxNode { tree: t, local });
            }
            local += 1;
        }
    }

    /// The handle for `node`, from whichever parse holds it. `None` is a
    /// node from a parse this build never registered — a bug at the caller,
    /// which debug builds stop on.
    pub(crate) fn lift(&self, node: Node<'t>) -> Option<SyntaxNode<'_, 't>> {
        let found = self.trees.iter().find_map(|t| t.lift(node));
        debug_assert!(found.is_some(), "node {node:?} is from a parse outside this build");
        found
    }

    /// Where the value `node` spells ends: its own end, short of the closer
    /// of every redundant paren that ends it. `$x = ($a || $b)` ends where
    /// `$b` does, so a construct in the value and one around it agree on the
    /// point whichever way the value is grouped. A chain that nests to the
    /// right (`elsif`, `$a = $b = …`) asks at every level and ends in one
    /// place, so an answer is kept for each value on the way down.
    pub(crate) fn value_end(&self, node: Node<'t>) -> Point {
        let mut ends = self.ends.borrow_mut();
        let mut way = vec![node];
        let end = loop {
            let last = *way.last().expect("starts at the node");
            if let Some(end) = ends.get(&last.id()) {
                break *end;
            }
            match super::ends_with(last) {
                Some(inner) => way.push(inner),
                None => break last.end_position(),
            }
        };
        ends.extend(way.into_iter().map(|n| (n.id(), end)));
        end
    }

    /// Where the last statement of `block` ends, short of the `}`: where an
    /// arm it is ends, and what the block does as it is left lands.
    pub(crate) fn block_tail(&self, block: Node<'t>) -> Point {
        super::NodeExt::elements(&block).last().map_or(block.end_position(), |last| self.value_end(last))
    }

    /// The smallest node holding the source range `start..end`, read as one
    /// tree: inside a replaced node, the injected parse's node. For a reader
    /// that holds only a span; one holding the node lifts it instead.
    pub(crate) fn covering(&self, start: Point, end: Point) -> Option<SyntaxNode<'_, 't>> {
        let mut found = None;
        let mut tree = 0;
        while let Some(local) = self.trees[tree].local_covering(start, end) {
            let t = &self.trees[tree];
            found = Some(SyntaxNode { tree: t, local });
            match t.injection_over(local) {
                Some((_, inner)) => tree = inner,
                None => break,
            }
        }
        found
    }

    /// `node`, then its ancestors nearest first, read as one tree: an
    /// injected parse's root climbs on to the host node it stands in for.
    pub(crate) fn climb_in_file<'a>(
        &'a self,
        node: SyntaxNode<'a, 't>,
    ) -> impl Iterator<Item = SyntaxNode<'a, 't>> + 'a {
        std::iter::successors(Some(node), move |n| {
            n.up().or_else(|| {
                let (host, local) = n.tree.stands_for?;
                Some(SyntaxNode { tree: &self.trees[host], local })
            })
        })
    }

    /// The file's own parse, the first registered.
    pub(crate) fn main(&self) -> &Structure<'t> {
        &self.trees[0]
    }

    /// The root of each parse, main tree first.
    pub(crate) fn roots(&self) -> impl Iterator<Item = Node<'t>> + '_ {
        self.trees.iter().map(|t| t.root().ts())
    }

    /// The root of the parse `node` belongs to.
    pub(crate) fn root_of(&self, node: Node<'t>) -> Option<Node<'t>> {
        Some(self.lift(node)?.tree.root().ts())
    }

    pub(crate) fn parent(&self, node: Node<'t>) -> Option<Node<'t>> {
        self.lift(node)?.up().map(|p| p.ts())
    }

    /// The tree's own parent link, a redundant paren included.
    pub(crate) fn parent_raw(&self, node: Node<'t>) -> Option<Node<'t>> {
        self.lift(node)?.parent_raw().map(|p| p.ts())
    }

    pub(crate) fn prev_sibling(&self, node: Node<'t>) -> Option<Node<'t>> {
        self.lift(node)?.prev().map(|p| p.ts())
    }

    /// Whether `node` is the last element of `parent`
    /// (`crate::cst::last_element(parent) == Some(node)`), read off the
    /// structure: O(depth of a paren around `node`) plus the trivia after it,
    /// where the element walk scans every child of `parent`.
    pub(crate) fn is_last_element(&self, parent: Node<'t>, node: Node<'t>) -> bool {
        self.child_holding(parent, node).is_some_and(|child| {
            std::iter::successors(child.next(), |n| n.next()).all(|n| !n.ts().is_named() || super::is_trivia(n.ts()))
        })
    }

    /// Which element of `parent` `node` is
    /// (`parent.elements().position(|e| e == node)`), read off the
    /// structure.
    pub(crate) fn element_index(&self, parent: Node<'t>, node: Node<'t>) -> Option<usize> {
        let child = self.child_holding(parent, node)?;
        (child.ts().is_named() && !super::is_trivia(child.ts())).then(|| child.placed().element as usize)
    }

    /// The child of `parent` that is `node`, or a redundant paren around it.
    fn child_holding(&self, parent: Node<'t>, node: Node<'t>) -> Option<SyntaxNode<'_, 't>> {
        let mut child = self.lift(node)?;
        if child.up().is_none_or(|p| p.ts().id() != parent.id()) {
            return None;
        }
        while let Some(p) = child.parent_raw().filter(|p| p.ts().id() != parent.id()) {
            child = p;
        }
        Some(child)
    }

    /// Strict ancestors of `node`, nearest first.
    pub(crate) fn ancestors(&self, node: Node<'t>) -> impl Iterator<Item = Node<'t>> + '_ {
        self.lift(node).into_iter().flat_map(|n| n.ancestors()).map(|n| n.ts())
    }

    /// The nodes of `kind` (a kind's id) around `node`, nearest first: what
    /// stands between two of them is climbed once.
    pub(crate) fn around(&self, node: Node<'t>, kind: u16) -> impl Iterator<Item = Node<'t>> + '_ {
        let known = self.nearest.borrow_mut().entry(kind).or_default().clone();
        let above = move |node: Node<'t>| {
            let at = self.lift(node)?;
            let found = known.from(at, |p| p.kind_id() == kind, |n, above| match n.up() {
                Some(p) if p.kind_id() == kind => Some(p.id()),
                _ => above.flatten(),
            })?;
            Some(at.at(found.0 - at.tree.base).ts())
        };
        std::iter::successors(above(node), move |n| above(*n))
    }
}


/// A node of a [`Structure`]: a borrowed tree plus the node's index in it.
#[derive(Clone, Copy)]
pub(crate) struct SyntaxNode<'a, 't> {
    tree: &'a Structure<'t>,
    local: u32,
}

impl PartialEq for SyntaxNode<'_, '_> {
    fn eq(&self, other: &Self) -> bool {
        self.local == other.local && std::ptr::eq(self.tree, other.tree)
    }
}
impl Eq for SyntaxNode<'_, '_> {}

impl std::fmt::Debug for SyntaxNode<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SyntaxNode({:?}, {})", self.id(), self.kind())
    }
}

impl<'a, 't> SyntaxNode<'a, 't> {
    fn entry(&self) -> &'a Entry<'t> {
        &self.tree.entries[self.local as usize]
    }
    fn at(&self, local: u32) -> SyntaxNode<'a, 't> {
        SyntaxNode { tree: self.tree, local }
    }
    /// The raw tree-sitter node, for readers not yet on the tree.
    pub(crate) fn ts(&self) -> Node<'t> {
        self.entry().ts
    }
    pub(crate) fn id(&self) -> NodeId {
        NodeId(self.tree.base + self.local)
    }
    pub(crate) fn start_byte(&self) -> usize {
        self.entry().start_byte as usize
    }
    pub(crate) fn end_byte(&self) -> usize {
        self.entry().end_byte as usize
    }
    /// The ids of this node and everything under it, in preorder.
    pub(crate) fn subtree(&self) -> std::ops::Range<usize> {
        let base = self.tree.base as usize;
        base + self.local as usize..base + self.entry().end as usize
    }
    /// [`SyntaxNode::subtree`], for a table keyed by id.
    pub(crate) fn subtree_ids(&self) -> std::ops::Range<NodeId> {
        self.id()..NodeId(self.tree.base + self.entry().end)
    }
    /// The outermost node sharing this node's range: the head of its
    /// same-range chain (a node and the parent it fills exactly), so every
    /// node of one chain answers the same site. O(chain length).
    pub(crate) fn site(&self) -> SyntaxNode<'a, 't> {
        let mut cur = *self;
        while let Some(p) = cur.up().filter(|p| p.range() == self.range()) {
            cur = p;
        }
        cur
    }
    /// The sites holding this node's, nearest first.
    pub(crate) fn enclosing_sites(&self) -> impl Iterator<Item = SyntaxNode<'a, 't>> {
        self.site().ancestors().filter(|a| a.is_site())
    }
    /// Whether this node heads its same-range chain.
    fn is_site(&self) -> bool {
        self.up().is_none_or(|p| p.range() != self.range())
    }
    fn range(&self) -> (u32, u32) {
        (self.entry().start_byte, self.entry().end_byte)
    }
    pub(crate) fn kind(&self) -> &'static str {
        self.entry().ts.kind()
    }
    pub(crate) fn kind_id(&self) -> u16 {
        self.tree.kinds[self.local as usize]
    }
    /// The node's kind, read off the kind column.
    pub(crate) fn kind_of<K: GrammarKind>(&self) -> K {
        K::from_id(self.kind_id())
    }
    /// Every node strictly under this one whose kind id is in `kinds`, in
    /// preorder: a scan of the kind column over the subtree's interval.
    pub(crate) fn descendants_of_kind<'k>(
        &self,
        kinds: &'k [impl GrammarKind],
    ) -> impl Iterator<Item = SyntaxNode<'a, 't>> + 'k
    where
        'a: 'k,
    {
        let tree = self.tree;
        let ids = self.local as usize + 1..self.entry().end as usize;
        tree.kinds[ids.clone()]
            .iter()
            .zip(ids)
            .filter(|(id, _)| kinds.iter().any(|k| k.id() == **id))
            .map(move |(_, local)| SyntaxNode { tree, local: local as u32 })
    }
    /// The node this one is a value of: a redundant paren around it, or a
    /// unary plus before it, is no more its parent than it is the value [`super::NodeExt::field`] hands
    /// down, so a climb and a descent name the same pairs.
    pub(crate) fn up(&self) -> Option<SyntaxNode<'a, 't>> {
        let mut parent = self.parent_raw()?;
        loop {
            let above = parent.parent_raw();
            // A unary plus stands where its operand does, so what reads the
            // two is above it.
            let mut stands = parent;
            let mut reader = above;
            while let Some(plus) = reader.filter(|r| super::plus_operand(r.ts()).is_some()) {
                (stands, reader) = (plus, plus.parent_raw());
            }
            if super::captured_value(reader.map(|a| a.ts()), stands.ts()).id() == parent.ts().id() {
                return Some(parent);
            }
            parent = above?;
        }
    }
    /// The tree's own parent link, a redundant paren included.
    pub(crate) fn parent_raw(&self) -> Option<SyntaxNode<'a, 't>> {
        let p = self.entry().parent;
        self.tree.climbed.set(self.tree.climbed.get() + 1);
        (p != NO_PARENT).then(|| self.at(p))
    }
    /// Strict ancestors, nearest first.
    pub(crate) fn ancestors(&self) -> impl Iterator<Item = SyntaxNode<'a, 't>> {
        std::iter::successors(self.up(), |n| n.up())
    }
    fn placed(&self) -> Placed {
        self.tree.places[self.local as usize]
    }
    /// Whether its parent runs it as one of a sequence: a named child
    /// outside every field. A child in a field is a part (a loop's body, a
    /// condition), and a comment is no statement.
    pub(crate) fn is_statement(&self) -> bool {
        let node = self.ts();
        self.placed().field == 0 && node.is_named() && !node.is_extra()
    }
    /// The first child.
    pub(crate) fn first_child(&self) -> Option<SyntaxNode<'a, 't>> {
        (self.local + 1 < self.entry().end).then(|| self.at(self.local + 1))
    }
    /// The last child, reached from the subtree's last node.
    pub(crate) fn last_child(&self) -> Option<SyntaxNode<'a, 't>> {
        let mut cur = (self.local + 1 < self.entry().end).then(|| self.at(self.entry().end - 1))?;
        while cur.entry().parent != self.local {
            cur = cur.parent_raw()?;
        }
        Some(cur)
    }
    /// The next child of the same parent: the node just past this one's
    /// subtree in preorder — O(1), never a scan of the parent's children.
    pub(crate) fn next(&self) -> Option<SyntaxNode<'a, 't>> {
        let parent = self.entry().parent;
        let next = self.entry().end;
        (parent != NO_PARENT && next < self.at(parent).entry().end).then(|| self.at(next))
    }
    /// The previous child of the same parent: the node just before this one
    /// in preorder, climbed back up to the parent's level — O(depth), never
    /// a scan of the parent's children.
    pub(crate) fn prev(&self) -> Option<SyntaxNode<'a, 't>> {
        let parent = self.entry().parent;
        if parent == NO_PARENT || self.local == parent + 1 {
            return None;
        }
        let mut cur = self.at(self.local - 1);
        while cur.entry().parent != parent {
            cur = cur.parent_raw()?;
        }
        Some(cur)
    }
}

/// The facts a consumer keeps per node, apart from the structure so a walk
/// can hold node handles while it writes: every fact in node order, one
/// slice per node. A consumer's own mutable state per fact is a `Vec`
/// indexed by the fact's position here.
pub(crate) struct NodeFacts<T> {
    /// `first[id]..first[id + 1]` are node `id`'s facts.
    first: Vec<u32>,
    facts: Vec<T>,
}

impl<T> NodeFacts<T> {
    /// Facts for a parse of `len` nodes. Facts on one node keep the order
    /// they come in.
    pub(crate) fn new(len: usize, mut items: Vec<(NodeId, T)>) -> Self {
        items.sort_by_key(|(id, _)| id.0);
        let mut first = vec![0u32; len + 1];
        for (id, _) in &items {
            first[id.0 as usize + 1] += 1;
        }
        for i in 1..first.len() {
            first[i] += first[i - 1];
        }
        NodeFacts { first, facts: items.into_iter().map(|(_, t)| t).collect() }
    }

    /// Every fact, nodes in preorder.
    pub(crate) fn all(&self) -> &[T] {
        &self.facts
    }

    /// The positions of the facts on the nodes `ids` (a subtree is one
    /// such interval).
    pub(crate) fn positions(&self, ids: std::ops::Range<usize>) -> std::ops::Range<usize> {
        self.first[ids.start] as usize..self.first[ids.end] as usize
    }

    /// The positions of the facts on node `id`.
    pub(crate) fn on(&self, id: NodeId) -> std::ops::Range<usize> {
        self.positions(id.index()..id.index() + 1)
    }
}

#[cfg(test)]
#[path = "syntax_tests.rs"]
mod tests;
