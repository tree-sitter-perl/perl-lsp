//! Ancestry walking: the parent-enumeration seam (`parents_of`), the
//! bounded isa walkers, the include-self MRO walk with its method
//! resolution, and the family/descendant walks.

use crate::model::roots::RootMember;
use super::*;

/// The REAL parent edges: the file's own `PackageFacts::parents` ∪
/// cross-file `above_cached`. One of `parents_of`'s two component
/// spellers — the graph's `EdgeKind::Inherits` derivation reads this
/// directly so the rail edge stays maskable.
pub fn real_parents_of(
    class: &str,
    local: &dyn LocalParents,
    module_index: Option<&dyn CrossFileLookup>,
) -> Vec<String> {
    above(class, local, module_index).parents
}

/// The classes above `class` that are written: the file's own, then every
/// other file's.
pub fn above(class: &str, local: &dyn LocalParents, module_index: Option<&dyn CrossFileLookup>) -> Above {
    let mut out = Above::default();
    out.add(local.declared_parents(class), local.declared_forwards(class));
    if let Some(idx) = module_index {
        let there = idx.above_cached(class);
        out.add(&there.parents, &there.forwards);
    }
    out
}

/// The classes a class looks in for a member it does not have, each once and
/// in order.
#[derive(Debug, Clone, Default)]
pub struct Above {
    /// What it inherits from.
    pub parents: Vec<String>,
    /// What it hands a member to that nothing it inherits has (php's
    /// `@mixin`). It is no object of these.
    pub forwards: Vec<String>,
}

impl Above {
    pub fn add(&mut self, parents: &[String], forwards: &[String]) {
        for (all, more) in [(&mut self.parents, parents), (&mut self.forwards, forwards)] {
            for class in more {
                if !all.contains(class) {
                    all.push(class.clone());
                }
            }
        }
    }
}

/// What stands above a class where a member it may not have is looked for,
/// each class once and in order.
#[derive(Debug, Default)]
pub struct Line {
    /// Everything it inherits.
    pub inherited: Vec<String>,
    /// What it and those forward to, looked in past all of them, the
    /// nearest class's first.
    pub forwards: Vec<String>,
}

/// The [`Line`] above `class`.
pub fn line_above(class: &str, local: &dyn LocalParents, module_index: Option<&dyn CrossFileLookup>) -> Line {
    use crate::model::graph::{bounded_dfs, WalkBound, WalkControl};
    let mut line = Line::default();
    let forwards = &mut line.forwards;
    bounded_dfs(
        class.to_string(),
        WalkBound::GRAPH,
        |c, out, _| {
            let above = above(c, local, module_index);
            out.extend(above.parents);
            for f in above.forwards {
                if !forwards.contains(&f) {
                    forwards.push(f);
                }
            }
        },
        &mut |c, _| {
            line.inherited.push(c.clone());
            WalkControl::Continue
        },
    );
    line
}

/// The rails `class` looks in, as class-graph nodes. The ONE speller of the
/// edge condition — `parents_of` composes it, and the graph's
/// `EdgeKind::Rail` derivation and the consult prefilter read it directly
/// (`layering_tests::rail_edge_has_one_speller`).
pub fn rails_reached_from<'a>(class: &'a str, rails: &'a [Rail]) -> impl Iterator<Item = String> + 'a {
    rails.iter().filter(move |r| r.reached_from.iter().any(|c| c == class)).map(|r| rail_node(&r.name))
}

/// The full parent enumeration: real ancestors ∪ the classes it forwards to
/// ∪ the rails it looks in. Every direct parent-enumeration site
/// (`collect_ancestor_methods`, the `Member` inheritance walk in
/// `witnesses/`) routes through here so they can't drift; graph walks
/// compose the same two spellers per edge kind. Real ancestors come
/// first; the rest are appended last so same-name overrides on a real parent
/// win. A rail has no parents of its own, so the walk's seen-set + depth
/// cap bound it like any edge.
pub fn parents_of(
    class: &str,
    local: &dyn LocalParents,
    module_index: Option<&dyn CrossFileLookup>,
    rails: &[Rail],
) -> Vec<String> {
    let Above { mut parents, forwards } = above(class, local, module_index);
    for other in forwards.into_iter().chain(rails_reached_from(class, rails)) {
        if !parents.contains(&other) {
            parents.push(other);
        }
    }
    parents
}

/// The isa family's face of THE bounded DFS (`graph::bounded_dfs` — one
/// engine under this and `GraphView::walk`, `docs/adr/sibling-forks.md`).
/// `parents_of` supplies the per-node parent seam (local
/// `PackageFacts::parents` ∪ cross-file `above_cached`); `predicate` says
/// whether a visited class ends the walk; `bound` is the call site's declared
/// guarantee (`WalkBound::ISA` — 200 visited classes, depth unbounded). Returns `true` iff one did; an exhausted walk answers
/// `false`. Ancestors are visited in MRO order (left parent's line first),
/// which existence-style predicates cannot observe.
pub(super) fn walk_ancestry(
    origin: &str,
    bound: crate::model::graph::WalkBound,
    mut parents_of: impl FnMut(&str) -> Vec<String>,
    mut predicate: impl FnMut(&str) -> bool,
) -> bool {
    use crate::model::graph::WalkControl;
    // The isa questions include self (`C0 isa C0`); the engine never
    // visits the origin, so it is classified here.
    if predicate(origin) {
        return true;
    }
    let mut hit = false;
    crate::model::graph::bounded_dfs(
        origin.to_string(),
        bound,
        |cur, out, _| out.extend(parents_of(cur)),
        &mut |cur, _| {
            hit = predicate(cur);
            if hit { WalkControl::Stop } else { WalkControl::Continue }
        },
    );
    hit
}

/// Does `class`, or one of its ancestors on the `local` parent graph,
/// satisfy `holds`? The isa walk (`walk_ancestry`) with an existence
/// predicate, for a caller that holds a file's parents but no analysis yet
/// (the extractor deciding whether a slot write declares).
pub fn class_or_ancestor(class: &str, local: &dyn LocalParents, mut holds: impl FnMut(&str) -> bool) -> bool {
    walk_ancestry(
        class,
        crate::model::graph::WalkBound::ISA,
        |cur| isa_parents(cur, local, None),
        |c| holds(c),
    )
}

/// The local+cross-file parent seam for the isa walkers: the file's own
/// declared parents first (preserving push order under a budget
/// truncation), then the cross-file graph via `module_index.above_cached`
/// (keyed by module name, which coincides with the class name here).
fn isa_parents(
    cur: &str,
    local: &dyn LocalParents,
    module_index: Option<&dyn CrossFileLookup>,
) -> Vec<String> {
    let mut v = local.declared_parents(cur).to_vec();
    if let Some(idx) = module_index {
        v.extend(idx.above_cached(cur).parents);
    }
    v
}

/// Does `class` equal `target` or descend from it? The single isa-walk seam
/// — both the `ReceiverGated` gate and `FileAnalysis::class_isa` route
/// through the shared [`walk_ancestry`] over the local+cross-file parent
/// graph, so the MRO is enumerated in exactly one place.
pub fn class_isa(
    class: &str,
    target: &str,
    local: &dyn LocalParents,
    module_index: Option<&dyn CrossFileLookup>,
) -> bool {
    walk_ancestry(
        class,
        crate::model::graph::WalkBound::ISA,
        |cur| isa_parents(cur, local, module_index),
        |c| c == target,
    )
}

/// Is everything `class` inherits from there to be read, through the same
/// local+cross-file isa seam as [`class_isa`]: each class in its ancestry,
/// itself included, one `declared` sees, and none given parents at run time
/// (`extends $base`, `with Role->generate(...)`, `push @ISA, $p`) in this
/// file or any that declares it? Then an `isa` that walk answers no to is no,
/// and a method it finds nowhere is nowhere.
pub fn ancestry_closed(
    class: &str,
    local: &dyn LocalParents,
    module_index: Option<&dyn CrossFileLookup>,
    declared: &dyn Fn(&str) -> bool,
) -> bool {
    !walk_ancestry(
        class,
        crate::model::graph::WalkBound::ISA,
        |cur| isa_parents(cur, local, module_index),
        |c| parents_unseen(c, local, module_index, declared),
    )
}

/// Whether `class` has parents the source doesn't say, or isn't there.
fn parents_unseen(
    class: &str,
    local: &dyn LocalParents,
    module_index: Option<&dyn CrossFileLookup>,
    declared: &dyn Fn(&str) -> bool,
) -> bool {
    !declared(class)
        || local.has_dynamic_parents(class)
        // The packages lane is never evicted.
        || module_index.is_some_and(|idx| {
            idx.visible_def_candidates(class, Acquire::Land).iter().any(|m| m.analysis.has_dynamic_parents(class))
        })
}

/// Whether a class of this name is declared in the file `symbols` are of, or
/// in one the index has. A `use Foo` (`SymKind::Module`) asks for the class
/// and declares nothing: the module may not be installed.
pub fn class_declared(name: &str, symbols: &SymbolTable, module_index: Option<&dyn CrossFileLookup>) -> bool {
    symbols.types_named(name).next().is_some()
        || module_index.is_some_and(|idx| idx.holds_class(name, Acquire::Land))
}

/// Every class `class` inherits from, through the same local+cross-file isa
/// seam as [`class_isa`]: what a join asks of the class order.
pub fn ancestry(class: &str, local: &dyn LocalParents, module_index: Option<&dyn CrossFileLookup>) -> Ancestry {
    let mut above = Vec::new();
    walk_ancestry(
        class,
        crate::model::graph::WalkBound::ISA,
        |cur| isa_parents(cur, local, module_index),
        |c| {
            above.push(c.to_string());
            false
        },
    );
    Ancestry::of(class, above)
}

/// The type order a join reads: the isa graph (local declared parents plus
/// the cross-file graph, through [`ancestry`]) and
/// the bag's language's subsumption rules.
#[derive(Clone, Copy)]
pub struct IsaOrder<'a> {
    pub local: &'a dyn LocalParents,
    pub module_index: Option<&'a dyn CrossFileLookup>,
    pub rules: &'a LatticeRules,
}

impl TypeOrder for IsaOrder<'_> {
    fn ancestry(&self, class: &str) -> Ancestry {
        ancestry(class, self.local, self.module_index)
    }

    fn holds(&self, rule: Subsumption) -> bool {
        self.rules.holds(rule)
    }
}

/// What a question asks of a class and each class it descends from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AncestorTest {
    /// It is this class.
    Is(String),
    /// Its name is this one or in its namespace, so a base that ships under
    /// it is recognised by name where its own file is not indexed.
    Under(String),
}

impl AncestorTest {
    pub fn holds(&self, class: &str) -> bool {
        match self {
            AncestorTest::Is(name) => class == name,
            AncestorTest::Under(namespace) => crate::model::conventions::in_namespace(class, namespace),
        }
    }
}

/// Does `class` or a class it descends from pass one of `tests`, through
/// the same local+cross-file isa seam as [`class_isa`]? Deliberately NOT
/// `parents_of`: a rail is where a class looks for a method (Mojo
/// helpers), not something it `isa`, so no gate may treat the classes that
/// reach one as its descendants.
pub fn class_descends_from(
    class: &str,
    tests: &[AncestorTest],
    local: &dyn LocalParents,
    module_index: Option<&dyn CrossFileLookup>,
) -> bool {
    walk_ancestry(
        class,
        crate::model::graph::WalkBound::ISA,
        |cur| isa_parents(cur, local, module_index),
        |c| tests.iter().any(|t| t.holds(c)),
    )
}

impl FileAnalysis {
    /// The order a query-time join over this file's values reads: its
    /// packages' parents, the index's graph, its language's rules.
    pub fn type_order<'a>(&'a self, module_index: Option<&'a dyn CrossFileLookup>) -> IsaOrder<'a> {
        IsaOrder {
            local: &self.packages,
            module_index,
            rules: crate::model::conventions::lattice_for(&self.language),
        }
    }

    /// Single-source-of-truth DFS ancestor walk for every per-class
    /// lookup on this file: walks `class_name` and every ancestor
    /// (local `PackageFacts::parents` ∪ cross-file `above_cached`),
    /// cycle-safe via a `seen` set, depth-capped at 20 (Perl's default
    /// MRO bound). Visitor decides when to stop via `ControlFlow::Break`.
    ///
    /// Both `resolve_method_in_ancestors` (find-first) and
    /// `for_each_dispatch_handler_on_class` (collect-all) route
    /// through here so the two code paths can never drift on MRO
    /// rules. New ancestor-aware queries should reuse it too rather
    /// than reroll the walk.
    /// The include-self MRO walk: visit `class_name` itself, then every
    /// proper ancestor in Perl's left-to-right DFS order. The one place
    /// self-handling lives for the "method on this class or up the
    /// chain" consumers — it runs their own closure on self, which is
    /// consumer-specific (so it can't live in `walk`, which has no
    /// closure for the origin). Proper-ancestor traversal is
    /// `walk(class, INHERITS)`. `SUPER::` — parents only, never self —
    /// is the bare `walk` (see `resolve_super_method`).
    pub fn for_each_ancestor_class(
        &self,
        class_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
        visit: impl FnMut(&str) -> std::ops::ControlFlow<()>,
    ) {
        let _ = self.for_each_ancestor_class_reporting_truncation(
            class_name,
            module_index,
            visit,
        );
    }

    /// [`Self::for_each_ancestor_class`], plus whether the walk was cut off
    /// by a graph bound.
    ///
    /// A truncated walk is indistinguishable from a small hierarchy: the
    /// visitor simply stops seeing ancestors. That is fine for a best-effort
    /// consumer and wrong for one whose answer means "this is the whole
    /// ancestry" — it would claim a closure it never enumerated.
    pub fn for_each_ancestor_class_reporting_truncation(
        &self,
        class_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
        mut visit: impl FnMut(&str) -> std::ops::ControlFlow<()>,
    ) -> bool {
        self.for_each_ancestor_class_at_depth(class_name, module_index, |c, _| visit(c))
    }

    /// [`Self::for_each_ancestor_class_reporting_truncation`], handing each
    /// class its inheritance depth from `class_name` (itself 0).
    pub fn for_each_ancestor_class_at_depth(
        &self,
        class_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
        mut visit: impl FnMut(&str, usize) -> std::ops::ControlFlow<()>,
    ) -> bool {
        if visit(class_name, 0).is_break() {
            return false;
        }
        let graph = crate::model::graph::GraphView::new(self, module_index);
        graph.walk_with_depth(
            crate::model::graph::Node::Class(class_name.to_string()),
            crate::model::graph::EdgeKindMask::INHERITS
                | crate::model::graph::EdgeKindMask::RAIL
                | crate::model::graph::EdgeKindMask::FORWARD,
            &mut |n, depth| match n {
                crate::model::graph::Node::Class(c) => match visit(c, depth) {
                    std::ops::ControlFlow::Break(()) => crate::model::graph::WalkControl::Stop,
                    std::ops::ControlFlow::Continue(()) => {
                        crate::model::graph::WalkControl::Continue
                    }
                },
                _ => crate::model::graph::WalkControl::Continue,
            },
        )
    }

    /// Test-only access to the include-self ancestor walk.
    #[cfg(test)]
    pub fn for_each_ancestor_class_test(
        &self,
        class_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
        visit: impl FnMut(&str) -> std::ops::ControlFlow<()>,
    ) {
        self.for_each_ancestor_class(class_name, module_index, visit)
    }

    /// `child isa ancestor`? — the MRO walk (local ∪ cross-file parents)
    /// as a predicate. `true` when `child == ancestor` too.
    pub fn class_isa(
        &self,
        child: &str,
        ancestor: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> bool {
        // `walk` yields reached nodes only, so the reflexive `X isa X`
        // is a direct check; the rest is an INHERITS traversal.
        if child == ancestor {
            return true;
        }
        let graph = crate::model::graph::GraphView::new(self, module_index);
        let mut found = false;
        graph.walk(
            crate::model::graph::Node::Class(child.to_string()),
            crate::model::graph::EdgeKindMask::INHERITS
                | crate::model::graph::EdgeKindMask::RAIL,
            &mut |n| {
                if matches!(n, crate::model::graph::Node::Class(c) if c == ancestor) {
                    found = true;
                    crate::model::graph::WalkControl::Stop
                } else {
                    crate::model::graph::WalkControl::Continue
                }
            },
        );
        found
    }

    /// The full **override family** of `(class, method)` — the contract root
    /// (topmost ancestor defining the method) plus every class that inherits or
    /// overrides it. The membership set for `OverrideScope::Hierarchy` rename:
    /// renaming any member rewrites them all, so an override never silently
    /// desyncs from its base (the standard IDE refactor). Gathered over PROVEN
    /// inheritance
    /// edges only (`@ISA`/`use parent`/Moo via `GraphView`), NEVER name matches
    /// — two unrelated classes both defining `sub render {}` with no edge
    /// between them are not a family.
    /// `want` is the family the asker names; the member walk admits per
    /// the language's member namespace.
    pub fn member_override_family<'k>(
        &self,
        class_name: &str,
        member: impl Into<MemberKey<'k>>,
        want: MemberKind,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> ClassSet {
        let member = member.into();
        let defines = |cls: &str| {
            matches!(
                self.resolve_member_key_in_ancestors(cls, member, module_index, want),
                Some(MethodResolution::Local { class: ref c, .. })
                    | Some(MethodResolution::CrossFile { class: ref c, .. })
                    if c == cls
            )
        };
        // Contract root: the topmost ancestor (incl. the cursor class) that
        // defines the method — an override roots at the base it overrides.
        let mut root = class_name.to_string();
        self.for_each_ancestor_class(class_name, module_index, |cls| {
            if defines(cls) {
                root = cls.to_string();
            }
            std::ops::ControlFlow::Continue(())
        });
        // Root + every class participating in its dispatch. Descendants
        // alone would miss a sibling that composes into a shared consumer,
        // which is where a role's caller lives — and `collect`'s membership
        // test is what turns that miss into an empty references answer.
        self.family(&root, Family::Dispatch, module_index)
    }

    /// The classes of `root`'s family, worked out once per sweep.
    fn family(&self, root: &str, family: Family, module_index: Option<&dyn CrossFileLookup>) -> ClassSet {
        SweepFamilies::shared(root, family, module_index, || {
            let mut classes = self.descendants(root, module_index);
            if family == Family::Dispatch {
                classes.extend(self.dispatch_participants(root, module_index));
            }
            classes.push(root.to_string());
            classes.into_iter().collect()
        })
    }

    /// Every class that participates in `class`'s dispatch for a method:
    /// the transitive `INHERITS_INV` descendants, PLUS the co-ancestors
    /// those descendants reach walking back UP their own MRO.
    ///
    /// The co-ancestor half is what a descendants-only walk cannot see. A
    /// concrete class assembles its dispatch table from SEVERAL parents
    /// (Moo/Moose `with`, `load_components`, multi-base `use base`), so a
    /// role that only CALLS `$self->m` sits alongside the role that defines
    /// it — sibling parents of one composer, neither below the other. The
    /// path between them is down to the shared composer and back up, which
    /// is why `INHERITS_INV` alone returns nothing and the caller sees an
    /// empty answer rather than a wrong one.
    ///
    /// One gather, two readers: `implementations_of` (which then subtracts
    /// its own contract line) and `member_override_family`. They disagreed
    /// while each had its own walk — `--implementations` found the sibling
    /// and `references` did not, from the same cursor.
    pub fn dispatch_participants(
        &self,
        class: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> std::collections::BTreeSet<String> {
        use crate::model::graph::{EdgeKindMask, GraphView, Node, WalkControl};
        let probe = GraphView::new(self, module_index);
        let descendants = self.descendants(class, module_index);
        let mut out: std::collections::BTreeSet<String> =
            descendants.iter().cloned().collect();
        for d in &descendants {
            probe.walk(
                Node::Class(d.clone()),
                EdgeKindMask::INHERITS | EdgeKindMask::RAIL,
                &mut |n| {
                    if let Node::Class(c) = n {
                        out.insert(c.clone());
                    }
                    WalkControl::Continue
                },
            );
        }
        out
    }

    /// Every transitive descendant of `class` over PROVEN inheritance edges
    /// only (`GraphView`'s `INHERITS_INV` walk), `class` left out.
    pub(super) fn descendants(&self, class: &str, module_index: Option<&dyn CrossFileLookup>) -> Vec<String> {
        use crate::model::graph::{EdgeKindMask, GraphView, Node, WalkControl};
        let mut descendants = Vec::new();
        GraphView::new(self, module_index).walk(Node::Class(class.to_string()), EdgeKindMask::INHERITS_INV, &mut |n| {
            if let Node::Class(c) = n {
                descendants.push(c.clone());
            }
            WalkControl::Continue
        });
        descendants
    }

    /// The rename family for a class-OWNED synthesized accessor (a Moo `has`
    /// reader, a DBIC column/relationship accessor): the owning class plus
    /// every transitive descendant that inherits it. Unlike
    /// `member_override_family`, it never searches UPWARD for a contract
    /// root — a synthesized accessor is owned by its declaring class, and a
    /// same-named method in a framework ancestor (`DBIx::Class::PK::id` vs a
    /// synthesized `id` column) is a name collision, not the same symbol.
    /// Rooting at that ancestor would fan the rename across every unrelated
    /// sibling subclass of it (rule #10: gate on the owner axis, never the
    /// bare name). The declaring class is already resolved by
    /// `attr_group_via_ancestors` before the group is minted, so `class_name`
    /// is the true owner even when the cursor sat on an inheriting subclass.
    pub fn owned_accessor_family(
        &self,
        class_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> ClassSet {
        self.family(class_name, Family::Owned, module_index)
    }

    /// Inheritance chain for a method rename: `[class, ..., defining_class]`.
    ///
    /// Cross-class method rename has to touch two distinct things:
    ///   * the `sub M` definition in whichever ancestor actually
    ///     defines the method, and
    ///   * every `$obj->M(...)` call site whose static `invocant_class`
    ///     is the rename target *or* an intermediate ancestor that
    ///     inherited (didn't override) the method.
    ///
    /// `rename_method_in_class` is per-class — so callers iterate this
    /// chain. Stops at the first ancestor that defines the method
    /// (inclusive); intermediate ancestors that *override* are
    /// skipped because they're a different method from the
    /// inheritance perspective.
    pub fn member_rename_chain<'k>(
        &self,
        class_name: &str,
        member: impl Into<MemberKey<'k>>,
        want: MemberKind,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<String> {
        let (defining, widened) = match self.resolve_member_key_in_ancestors(class_name, member.into(), module_index, want) {
            Some(MethodResolution::Local { class, .. }) => (class, false),
            Some(MethodResolution::CrossFile { class, widened, .. }) => (class, widened),
            Some(MethodResolution::Root { .. }) | None => return vec![class_name.to_string()],
        };
        let mut chain = Vec::new();
        self.for_each_ancestor_class(class_name, module_index, |cls| {
            chain.push(cls.to_string());
            if cls == defining {
                std::ops::ControlFlow::Break(())
            } else {
                std::ops::ControlFlow::Continue(())
            }
        });
        if chain.is_empty() { chain.push(class_name.to_string()); }
        // An imported sub is declared by no ancestor, but by the module it
        // came from. A same-leaf stand-in is only a guess at the class.
        if !widened && !chain.contains(&defining) {
            chain.push(defining);
        }
        chain
    }

    /// Does `cls` ITSELF define/bridge `method_name`? The per-class check —
    /// no ancestor walk — factored out of the MRO loop so normal dispatch and
    /// `SUPER::` share one definition of "this class has the method". (a) local
    /// symbols packaged under `cls`, (b) local plugin-namespace entities
    /// bridged to `cls`, (c) cross-file: `cls`'s own module, cross-package
    /// typeglob installs, and plugin bridges from other files. Only a
    /// declaration the language's member namespace lets `want` reach
    /// answers (`MemberKind::admits_decl`).
    pub(super) fn method_resolution_on_class(
        &self,
        cls: &str,
        member: MemberKey<'_>,
        module_index: Option<&dyn CrossFileLookup>,
        want: MemberKind,
    ) -> Option<MethodResolution> {
        self.member_resolution_on_class_pass(cls, member, module_index, want)
    }

    /// Whether `class` declares the member `name` here: a callable where it
    /// is `called`, else a data member.
    pub fn declares_member(&self, class: &str, name: &str, called: bool) -> bool {
        match called {
            true => !self.callables_in_class(name, class).is_empty(),
            false => self.named_in_class(name, class).into_iter().any(|s| self.symbol_is_class_content(s)),
        }
    }

    fn member_resolution_on_class_pass(
        &self,
        cls: &str,
        member: MemberKey<'_>,
        module_index: Option<&dyn CrossFileLookup>,
        want: MemberKind,
    ) -> Option<MethodResolution> {
        let namespace = self.member_spaces();
        // A callable-only arm (plugin entities, typeglob installs, bridges)
        // answers only an ask that reaches callables.
        let reaches_callables = want.admits_decl(SymKind::Sub, None, namespace);
        // (a) Local symbols in this file packaged under `cls`. Methods AND
        // data members, as the namespace admits them. A
        // Variable/Field must be the class's OWN content — a lexical local
        // inside an inline method carries the class as sticky `package` too
        // (`T* data = this->data();` in a member body is NOT member `data`).
        let local: Vec<&Symbol> = match member {
            MemberKey::Named(n) => self.named_in_class(n, cls),
            MemberKey::Constructor => self.constructors_in_class(cls),
        };
        for sym in local {
            let member_kind = match sym.kind {
                SymKind::Sub | SymKind::Method => true,
                _ => self.symbol_is_class_content(sym),
            };
            // A re-export (`using Base::m;`) is API surface, not a def —
            // fall through so the walk reaches the origin ancestor.
            if member_kind && want.admits_decl(sym.kind, sym.member_space, namespace) && !sym.is_reexport() {
                return Some(MethodResolution::Local { class: cls.to_string(), sym_id: sym.id });
            }
        }
        // (b) Local plugin-namespace entities bridged to `cls`.
        if reaches_callables {
            let mut hit = None;
            let _ = self.for_each_entity_bridged_to(cls, |sym| {
                if matches!(sym.kind, SymKind::Sub | SymKind::Method) && member.admits(sym) {
                    hit = Some(sym.id);
                    return std::ops::ControlFlow::Break(());
                }
                std::ops::ControlFlow::Continue(())
            });
            if let Some(sym_id) = hit {
                return Some(MethodResolution::Local { class: cls.to_string(), sym_id });
            }
        }
        // (c) Cross-file: the cached module for `cls` itself (real
        // CPAN/user-defined methods) plus plugin-emitted methods registered via
        // bridges from other workspace files (rule #8 — `for_each_entity_
        // bridged_to`).
        if let Some(idx) = module_index {
            // EVERY file declaring `cls` that the QUERY can see is a
            // candidate (a Perl package reopens anywhere; the name-slot
            // winner alone would hide a method the losing file defines).
            // `visible_def_candidates` applies the scope: a closure-scoped
            // (pack) origin narrows to connected files — an unrelated TU's
            // same-named class must not hijack the walk — while Perl gets
            // the whole relation. The goto-def consumer re-picks the
            // defining candidate with the same test.
            // The set may be WIDENED: nothing indexed declares `cls`, so
            // the same-leaf classes of other namespaces stand in. Each
            // then answers under its OWN identity — the member lives on
            // the stranger — and the verdict rides the result.
            let (cands, verdict) = idx.visible_def_candidates_widening(cls, Acquire::Land);
            let widened = verdict.widened();
            let declared = verdict.identity(cls);
            let leaf = name_match_key(cls, self.names());
            // `sub NAME;` with no body answers only where no file defines it.
            let mut bodiless: Option<MethodResolution> = None;
            for cached in cands {
                // Rows-backed pre-filter (`docs/prompt-relational-iteration.md`):
                // skip the rehydrate when the row store PROVES this candidate
                // declares nothing named `method_name` under `cls`. Fail-open
                // everywhere the store cannot speak.
                // The rows carry names, not roles: a by-role ask reads the
                // candidate's symbols.
                let may_declare = widened
                    || member.name().is_none_or(|n| idx.candidate_may_declare(&cached, n, declared));
                if !may_declare {
                    crate::util::ghost_stats::count("mroc.candidate_prefiltered");
                    continue;
                }
                // Class-scoped, not file-scoped: a pack file holds MANY
                // classes, so "some sub of this name exists in cls's file"
                // would let an unrelated same-named member hijack
                // the walk at `cls` and stop it before the true ancestor.
                // Re-exports fall through, same as the local arm.
                // Symbols-axis read only (existence, kind, package, class-
                // content — never the bag/refs), so the import tier answers
                // from its resident copy instead of decoding the whole blob.
                // Fetched-vs-matched for this walk. The comment above says the
                // symbols-axis read answers from the resident copy; that holds
                // only while the copy still HAS symbols, and the workspace tier
                // strips them, so at scale this is a decode per candidate.
                crate::util::ghost_stats::count("mroc.candidate_fetched");
                let whole = crate::util::ghost_stats::in_ancestor_walk(|| {
                    idx.symbols_present(&cached)
                });
                let cand_cls: String = if widened {
                    whole
                        .declared_class_with_leaf(&leaf)
                        .map(|s| s.name.clone())
                        .unwrap_or_else(|| cls.to_string())
                } else {
                    declared.to_string()
                };
                let mut held = match member {
                    MemberKey::Named(n) => whole.symbols.named_in(n, Some(&cand_cls)).collect(),
                    MemberKey::Constructor => whole.symbols.constructors_in(Some(&cand_cls)).collect::<Vec<_>>(),
                }
                .into_iter();
                let found = held.find(|s| {
                    !s.is_reexport()
                        && want.admits_decl(s.kind, s.member_space, namespace)
                        && (matches!(s.kind, SymKind::Sub | SymKind::Method)
                            // On the WHOLE view: the class-content test
                            // resolves the owning container through
                            // `symbols_named`, which the evicted copy
                            // answers empty.
                            || whole.symbol_is_class_content(s))
                });
                let has_member = found.is_some();
                crate::util::ghost_stats::count(if has_member {
                    "mroc.candidate_matched"
                } else {
                    "mroc.candidate_wasted"
                });
                if let Some(sym) = found {
                    let here = MethodResolution::CrossFile { class: cand_cls, member: sym.name.clone(), at: Some(Declared::new(&cached, &whole, sym)), widened, flags: sym.flags };
                    if !sym.flags.contains(SymbolFlags::BODILESS) {
                        return Some(here);
                    }
                    bodiless.get_or_insert(here);
                }
                // A cross-file DBIC result class's column/relationship accessors
                // are deferred plugin emissions (`GatedEmission`); the index's
                // views hand out the copy with them applied, so the
                // `has_member` check above already sees them — no per-query
                // enrichment hop here (that nested a full enrichment per hop and
                // overflowed the stack on deep dep graphs).
            }
            // Cross-package typeglob install: the method is attributed to `cls`
            // but lives in a differently-named module file (`*{'DateTime::'.
            // $sub} = …` inside `package DateTime::PP`).
            // The remaining lanes are keyed by name.
            let (true, Some(method_name)) = (reaches_callables, member.name()) else {
                return bodiless;
            };
            if let Some(at) = declared_in_package(idx, cls, method_name) {
                let declared_only = at.is_bodiless();
                let here = MethodResolution::CrossFile { class: cls.to_string(), member: method_name.to_string(), at: Some(at), widened: false, flags: SymbolFlags::empty() };
                if !declared_only {
                    return Some(here);
                }
                bodiless.get_or_insert(here);
            }
            // Plugin-bridged method (a Mojo helper synthesized in another file,
            // bridged to `cls`).
            let mut bridged: Option<(Declared, SymbolFlags)> = None;
            idx.for_each_entity_bridged_to_named(cls, method_name, &mut |_, cached, sym| {
                use std::ops::ControlFlow;
                if !matches!(sym.kind, SymKind::Sub | SymKind::Method) {
                    return ControlFlow::Continue(());
                }
                if sym.name == method_name {
                    bridged = Some((Declared::new(cached, &idx.symbols_present(cached), sym), sym.flags));
                    return ControlFlow::Break(());
                }
                ControlFlow::Continue(())
            });
            if let Some((at, flags)) = bridged {
                return Some(MethodResolution::CrossFile { class: cls.to_string(), member: method_name.to_string(), at: Some(at), widened: false, flags });
            }
            return bodiless;
        }
        None
    }

    /// Walk the inheritance chain to find a CALLED member (DFS, Perl's
    /// default MRO).
    pub fn resolve_method_in_ancestors(
        &self,
        class_name: &str,
        method_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<MethodResolution> {
        self.resolve_member_in_ancestors(class_name, method_name, module_index, MemberKind::CALLABLE)
    }

    /// Walk the inheritance chain to find a VALUE member — what a
    /// `FieldAccess` ref names.
    pub fn resolve_field_in_ancestors(
        &self,
        class_name: &str,
        field_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<MethodResolution> {
        self.resolve_member_in_ancestors(class_name, field_name, module_index, MemberKind::VALUE)
    }

    /// The MRO walk both member walks share. Which declarations answer
    /// `want` is the language's `MemberSpaces`: per family, a call
    /// reaches only callables and a value read only values; in one shared
    /// namespace the nearest declaration of the name answers either.
    pub fn resolve_member_in_ancestors(
        &self,
        class_name: &str,
        method_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
        want: MemberKind,
    ) -> Option<MethodResolution> {
        self.resolve_member_key_in_ancestors(class_name, MemberKey::Named(method_name), module_index, want)
    }

    /// The constructor a construction of `class_name` runs: the nearest
    /// class of its MRO that declares one answers.
    pub fn resolve_constructor_in_ancestors(
        &self,
        class_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<MethodResolution> {
        self.resolve_member_key_in_ancestors(class_name, MemberKey::Constructor, module_index, MemberKind::CALLABLE)
    }

    /// The constructor `resolve_constructor_in_ancestors` finds, as the
    /// class declaring it and its name — where the member is known, the
    /// name-keyed lanes (a definition's location, an override family)
    /// take it from here.
    pub fn constructor_of(
        &self,
        class_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<(String, String)> {
        match self.resolve_constructor_in_ancestors(class_name, module_index)? {
            MethodResolution::Local { class, sym_id } => Some((class, self.symbol(sym_id).name.clone())),
            MethodResolution::CrossFile { class, member, .. } => Some((class, member)),
            // Nothing in the source is called by its name.
            MethodResolution::Root { .. } => None,
        }
    }

    /// The member `r` calls on `class`: the one its token names, or the
    /// constructor a construction runs. `None` when a construction's class
    /// has no constructor, not even one its language gives it.
    pub fn called_member<'r>(
        &self,
        r: &'r Ref,
        class: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<CalledMember<'r>> {
        match r.member_key(self.names()) {
            MemberKey::Named(n) => Some(CalledMember::Named(n.into())),
            MemberKey::Constructor => self.constructor_run(class, module_index),
        }
    }

    /// The constructor a construction of `class` runs.
    pub fn constructor_run(&self, class: &str, module_index: Option<&dyn CrossFileLookup>) -> Option<CalledMember<'static>> {
        Some(match self.resolve_constructor_in_ancestors(class, module_index)? {
            MethodResolution::Local { sym_id, .. } => CalledMember::Named(self.symbol(sym_id).name.clone().into()),
            MethodResolution::CrossFile { member, .. } => CalledMember::Named(member.into()),
            MethodResolution::Root { member, .. } => CalledMember::Root(member),
        })
    }

    /// `resolve_member_in_ancestors`, asking by name or by role. The
    /// namespaces the site may legally reach are walked first, the whole
    /// MRO; only when none answers are the illegal ones walked, so a
    /// legal ancestor member beats an illegal own one and a legal site
    /// pays nothing for them.
    pub fn resolve_member_key_in_ancestors(
        &self,
        class_name: &str,
        member: MemberKey<'_>,
        module_index: Option<&dyn CrossFileLookup>,
        want: MemberKind,
    ) -> Option<MethodResolution> {
        self.resolve_member_key_found(class_name, member, module_index, want).map(|(found, _)| found)
    }

    /// `resolve_member_key_in_ancestors`, saying how the class had it.
    fn resolve_member_key_found(
        &self,
        class_name: &str,
        member: MemberKey<'_>,
        module_index: Option<&dyn CrossFileLookup>,
        want: MemberKind,
    ) -> Option<(MethodResolution, HeldBy)> {
        self.resolve_member_key_walk(class_name, member, module_index, want.legal())
            .or_else(|| Some((self.resolve_member_key_walk(class_name, member, module_index, want.illegal_only()?)?.0, HeldBy::Declaration)))
            .or_else(|| {
                let callable = want.admits_decl(SymKind::Sub, None, self.member_spaces());
                let (name, index) = (member.name().filter(|_| callable)?, module_index?);
                let mut found = None;
                self.for_each_ancestor_class(class_name, Some(index), |cls| {
                    found = self.imported_on_class(cls, name, ImportEvidence::Likely, index);
                    match found {
                        Some(_) => std::ops::ControlFlow::Break(()),
                        None => std::ops::ControlFlow::Continue(()),
                    }
                });
                Some((found?, HeldBy::Import))
            })
            .or_else(|| Some((self.root_member(class_name, member, module_index, want)?, HeldBy::Declaration)))
    }

    /// What the language gives `class_name` where its whole MRO has no such
    /// member: what source adds to the root class, else the root's own.
    fn root_member(
        &self,
        class_name: &str,
        member: MemberKey<'_>,
        module_index: Option<&dyn CrossFileLookup>,
        want: MemberKind,
    ) -> Option<MethodResolution> {
        let root = &crate::model::conventions::conventions_of(&self.language).root;
        let added = root.class.and_then(|class| self.method_resolution_on_class(class, member, module_index, want));
        added.or_else(|| {
            want.admits_decl(SymKind::Method, None, self.member_spaces()).then_some(())?;
            Some(MethodResolution::Root { class: root.class.unwrap_or(class_name).to_string(), member: root.member(member)? })
        })
        .or_else(|| {
            let given = root.keyword_member(member)?;
            self.declared_by_keyword(class_name, module_index).then(|| MethodResolution::Root { class: class_name.to_string(), member: given })
        })
    }

    /// Whether `class` is declared with the language's keyword for a class.
    fn declared_by_keyword(&self, class: &str, module_index: Option<&dyn CrossFileLookup>) -> bool {
        let declares = |file: &FileAnalysis| file.symbols.types_named(class).any(|s| s.kind == SymKind::Class);
        declares(self) || module_index.is_some_and(|idx| idx.visible_def_candidates(class, Acquire::Land).iter().any(|m| declares(&idx.symbols_present(m))))
    }

    /// Whether every class has the method: the language gives it to all of
    /// them (`can`), or source does (`sub UNIVERSAL::dump`).
    pub fn every_class_has(&self, method: &str, module_index: Option<&dyn CrossFileLookup>) -> bool {
        self.root_member("", MemberKey::Named(method), module_index, MemberKind::CALLABLE).is_some()
    }

    /// The package whose sub a call of `name` on `class_name` runs, where
    /// the class has it under that name by importing it from a module that
    /// shows it: the call names that sub, not a member of the class.
    pub fn method_import_origin(&self, class_name: &str, name: &str, module_index: Option<&dyn CrossFileLookup>) -> Option<String> {
        match self.resolve_member_key_found(class_name, MemberKey::Named(name), module_index, MemberKind::CALLABLE)? {
            (_, HeldBy::Declaration) => None,
            (MethodResolution::Local { class, sym_id }, HeldBy::Import) => (self.symbol(sym_id).name == name).then_some(class),
            (MethodResolution::CrossFile { class, member, .. }, HeldBy::Import) => (member == name).then_some(class),
            (MethodResolution::Root { .. }, HeldBy::Import) => None,
        }
    }

    /// The declaration whose body a call of the method `found` runs: the
    /// member it gives another name to (`Installs::Member`), else itself.
    /// The name the call spells stays `found`'s own.
    pub fn method_run_by(&self, found: MethodResolution, module_index: Option<&dyn CrossFileLookup>) -> MethodResolution {
        let mut at = found;
        // A trait may rename what it renames from another.
        for _ in 0..crate::model::graph::WalkBound::ISA.max_visits {
            let installs = |sym: &Symbol| match &sym.detail {
                SymbolDetail::Sub { installs: Some(installs), .. } => match &**installs {
                    Installs::Member(run) => Some(run.clone()),
                    Installs::Here(_) => None,
                },
                _ => None,
            };
            let renames = match &at {
                MethodResolution::Local { sym_id, .. } => installs(self.symbol(*sym_id)),
                MethodResolution::CrossFile { at: Some(there), .. } => {
                    module_index.and_then(|idx| installs(there.symbol(&idx.symbols_present(&there.module))?))
                }
                MethodResolution::CrossFile { at: None, .. } | MethodResolution::Root { .. } => None,
            };
            let source = renames.and_then(|run| run.of.iter().find_map(|c| self.resolve_method_in_ancestors(c, &run.name, module_index)));
            match source {
                Some(source) => at = source,
                None => break,
            }
        }
        at
    }

    /// The class whose own `name` a method call on `class_name` runs, where
    /// that is a sub the class declares and not one it imported.
    pub(super) fn resolve_method_declared_up_from(&self, class_name: &str, name: &str, index: &dyn CrossFileLookup) -> Option<String> {
        match self.resolve_member_key_walk(class_name, MemberKey::Named(name), Some(index), MemberKind::CALLABLE.legal())? {
            (_, HeldBy::Import) => None,
            (MethodResolution::Local { class, .. } | MethodResolution::CrossFile { class, .. }, HeldBy::Declaration) => Some(class),
            (MethodResolution::Root { .. }, _) => None,
        }
    }

    /// The import a method call of `name` finds in the package `cls`, over
    /// every file that writes the package.
    fn method_import(&self, cls: &str, name: &str, evidence: ImportEvidence, index: &dyn CrossFileLookup) -> Option<ImportedMethod> {
        let candidates = index.visible_def_candidates(cls, Acquire::Land);
        let tables = std::iter::once(&self.imports).chain(candidates.iter().map(|c| &c.analysis.imports));
        imported_method(tables, cls, name, evidence, index)
    }

    /// The sub `name` the package `cls` imported, where it is declared: by
    /// the module the `use` names, or by one that module took it from. Where
    /// none shows it (XS, not installed, or made by the `use` itself:
    /// `use Plack::Util::Accessor qw(app)`), the package still holds it, as
    /// its own.
    fn imported_on_class(&self, cls: &str, name: &str, evidence: ImportEvidence, index: &dyn CrossFileLookup) -> Option<MethodResolution> {
        let mut seen: Vec<ImportedMethod> = Vec::new();
        let first = match evidence {
            ImportEvidence::Listed => import_run_as_method(&self.imports, &self.packages, cls, name, index),
            ImportEvidence::Likely => self.method_import(cls, name, evidence, index),
        };
        let mut hop = Some(first?);
        while let Some(at) = hop {
            if let Some(found) = self.method_resolution_on_class(&at.module, MemberKey::Named(&at.remote), Some(index), MemberKind::CALLABLE) {
                return Some(found);
            }
            hop = self.method_import(&at.module, &at.remote, ImportEvidence::Likely, index).filter(|next| !seen.contains(next));
            seen.push(at);
        }
        Some(MethodResolution::CrossFile { class: cls.to_string(), member: name.to_string(), at: None, widened: false, flags: SymbolFlags::empty() })
    }

    fn resolve_member_key_walk(
        &self,
        class_name: &str,
        member: MemberKey<'_>,
        module_index: Option<&dyn CrossFileLookup>,
        want: MemberKind,
    ) -> Option<(MethodResolution, HeldBy)> {
        let _t = crate::util::ghost_stats::ScopedNs::start("mroc.total");
        // An instance's own slots answer before any class member, ancestors
        // included in each (`InstanceSlots::BeforeClass`): python reads the
        // instance `__dict__`, then the class.
        let slot_name = member.name().filter(|_| {
            self.names().instance_slots == InstanceSlots::BeforeClass
                && want.admits_decl(SymKind::HashKeyDef, None, self.member_spaces())
        });
        if let Some(method_name) = slot_name {
            let mut slot: Option<MethodResolution> = None;
            self.for_each_ancestor_class(class_name, module_index, |cls| {
                match self.slot_on_class(cls, method_name, module_index) {
                    Some(r) => {
                        slot = Some(r);
                        std::ops::ControlFlow::Break(())
                    }
                    None => std::ops::ControlFlow::Continue(()),
                }
            });
            if let Some(slot) = slot {
                return Some((slot, HeldBy::Declaration));
            }
        }
        let import = member.name().zip(module_index).filter(|_| want.admits_decl(SymKind::Sub, None, self.member_spaces()));
        let mut result: Option<(MethodResolution, HeldBy)> = None;
        self.for_each_ancestor_class(class_name, module_index, |cls| {
            match self.method_resolution_on_class(cls, member, module_index, want) {
                Some(r) => {
                    result = Some((r, HeldBy::Declaration));
                    std::ops::ControlFlow::Break(())
                }
                None => {
                    result = import
                        .and_then(|(name, index)| self.imported_on_class(cls, name, ImportEvidence::Listed, index))
                        .map(|found| (found, HeldBy::Import));
                    match result {
                        Some(_) => std::ops::ControlFlow::Break(()),
                        None => std::ops::ControlFlow::Continue(()),
                    }
                }
            }
        });
        result
    }

    /// `cls`'s own instance slot `name` (`slot_class_of`): this file's, else
    /// one a file declaring `cls` holds.
    fn slot_on_class(
        &self,
        cls: &str,
        name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<MethodResolution> {
        if let Some(slot) = self.slot_named(name, cls) {
            return Some(MethodResolution::Local { class: cls.to_string(), sym_id: slot.id });
        }
        let idx = module_index?;
        for cached in idx.visible_def_candidates(cls, Acquire::Land) {
            if !idx.candidate_may_declare(&cached, name, cls) {
                continue;
            }
            let whole = idx.symbols_present(&cached);
            if let Some(slot) = whole.slot_named(name, cls) {
                return Some(MethodResolution::CrossFile { class: cls.to_string(), member: name.to_string(), at: Some(Declared::new(&cached, &whole, slot)), widened: false, flags: slot.flags });
            }
        }
        None
    }

    /// Is the class that answered a member resolution declared with `flag`
    /// (php: an interface, a trait)? Cost-shaped by the hit kind: a Local
    /// hit consults only the local symbols (for Perl that scan never
    /// matches — no class carries a flavor flag — and no cross-file work
    /// happens); a CrossFile hit also asks the class's candidate files,
    /// whose resident copies answer as they stand (`PackageFacts::flavor`
    /// survives the strip).
    pub(crate) fn hit_class_declared(
        &self,
        cls: &str,
        flag: SymbolFlags,
        r: &MethodResolution,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> bool {
        match r {
            MethodResolution::Local { .. } => self.declares_class_with(cls, flag),
            MethodResolution::Root { .. } => false,
            MethodResolution::CrossFile { .. } => {
                self.declares_class_with(cls, flag)
                    || module_index.is_some_and(|i| {
                        i.visible_def_candidates(cls, Acquire::Land)
                            .iter()
                            .any(|c| c.analysis.declares_class_with(cls, flag))
                    })
            }
        }
    }

    /// Whether `class` is a trait or role: its methods run on an object of
    /// the classes that take it in, never on one of its own.
    pub fn is_composed(&self, class: &str, module_index: Option<&dyn CrossFileLookup>) -> bool {
        let here = |f: &FileAnalysis| f.declares_class_with(class, SymbolFlags::TRAIT) || f.is_role_package(class);
        here(self) || module_index.is_some_and(|i| i.visible_def_candidates(class, Acquire::Land).iter().any(|c| here(&c.analysis)))
    }

    /// Whether no object is of both classes: a class extends one other at
    /// most, neither is an interface, and neither is above the other.
    pub fn classes_apart(&self, a: &str, b: &str, module_index: Option<&dyn CrossFileLookup>) -> bool {
        let order = self.bag_context(module_index);
        let is_class = |class: &str| {
            let other = SymbolFlags::INTERFACE | SymbolFlags::TRAIT;
            !self.declares_class_with(class, other)
                && !module_index.is_some_and(|i| i.visible_def_candidates(class, Acquire::Land).iter().any(|c| c.analysis.declares_class_with(class, other)))
        };
        order.holds(Subsumption::OneParent)
            && !order.ancestry(a).isa(b)
            && !order.ancestry(b).isa(a)
            && [a, b].iter().all(|class| order.ancestry_closed(class) && is_class(class))
    }

    /// Does THIS file declare `class` with the flavor `flag` (an interface,
    /// a trait)? Answers on a stripped copy too.
    pub fn declares_class_with(&self, class: &str, flag: SymbolFlags) -> bool {
        self.packages.get(class).is_some_and(|f| f.flavor.intersects(flag))
    }

    /// `$self->SUPER::m` dispatch: resolve `method_name` over `enclosing`'s
    /// parents' MRO, skipping `enclosing` itself (Perl's SUPER searches the
    /// current package's parents). Walks the FULL DFS MRO — every parent in
    /// `@ISA`, not just the first — so a method defined on a later parent (or a
    /// grandparent reached only through it) resolves exactly as Perl would.
    pub fn resolve_super_method(
        &self,
        enclosing: &str,
        method_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<MethodResolution> {
        // SUPER:: searches the PARENTS, never the enclosing class — so
        // it is the bare `walk`, origin-excluded by construction.
        let mut result: Option<MethodResolution> = None;
        let graph = crate::model::graph::GraphView::new(self, module_index);
        graph.walk(
            crate::model::graph::Node::Class(enclosing.to_string()),
            crate::model::graph::EdgeKindMask::INHERITS
                | crate::model::graph::EdgeKindMask::RAIL
                | crate::model::graph::EdgeKindMask::FORWARD,
            &mut |n| {
                let crate::model::graph::Node::Class(cls) = n else {
                    return crate::model::graph::WalkControl::Continue;
                };
                match self.method_resolution_on_class(cls, MemberKey::Named(method_name), module_index, MemberKind::CALLABLE) {
                    Some(r) => {
                        result = Some(r);
                        crate::model::graph::WalkControl::Stop
                    }
                    None => crate::model::graph::WalkControl::Continue,
                }
            },
        );
        result.or_else(|| self.root_member(enclosing, MemberKey::Named(method_name), module_index, MemberKind::CALLABLE))
    }

    /// Whether `class_name` may get methods from something nobody can read:
    /// one it inherits from ([`ancestry_closed`]) or forwards to (php's
    /// `@mixin`). A method found on none of the known ones may then be there,
    /// so the `unresolved-method` diagnostic stays silent rather than claim
    /// it is missing. A rail is a method bridge, no ancestor, and leaves
    /// nothing unread.
    pub fn class_has_unresolved_ancestor(
        &self,
        class_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> bool {
        use crate::model::graph::{EdgeKindMask, GraphView, Node, WalkControl};
        let root = crate::model::conventions::conventions_of(&self.language).root.class;
        let unseen = |c: &str| {
            root != Some(c) && parents_unseen(c, &self.packages, module_index, &|c| class_declared(c, self.symbols(), module_index))
        };
        let mut found = unseen(class_name);
        if !found {
            GraphView::new(self, module_index).walk(Node::Class(class_name.to_string()), EdgeKindMask::INHERITS | EdgeKindMask::FORWARD, &mut |n| {
                found = matches!(n, Node::Class(c) if unseen(c));
                if found { WalkControl::Stop } else { WalkControl::Continue }
            });
        }
        found
    }

    /// Collect methods from a class and its ancestors, deduping by name
    /// (child shadows parent). The MRO is `for_each_ancestor_class`, so a
    /// class reached by several paths (a diamond, components over one base)
    /// is collected once. A `spelled` namespace's members are labelled as
    /// declared (`Symbol::offered_as`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn collect_ancestor_methods(
        &self,
        class_name: &str,
        module_index: Option<&dyn CrossFileLookup>,
        candidates: &mut Vec<CompletionCandidate>,
        seen_names: &mut HashSet<String>,
        site: &NamingSite,
        space: Option<NamespaceId>,
        spelled: bool,
    ) {
        self.for_each_ancestor_class_at_depth(class_name, module_index, |c, depth| {
            self.collect_class_methods(class_name, c, depth, module_index, candidates, seen_names, site, space, spelled);
            std::ops::ControlFlow::Continue(())
        });
    }

    /// One class's own methods for `collect_ancestor_methods`: local,
    /// bridged plugin entities, and every cross-file file declaring it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn collect_class_methods(
        &self,
        original_class: &str,
        class_name: &str,
        depth: usize,
        module_index: Option<&dyn CrossFileLookup>,
        candidates: &mut Vec<CompletionCandidate>,
        seen_names: &mut HashSet<String>,
        site: &NamingSite,
        space: Option<NamespaceId>,
        spelled: bool,
    ) {
        // Access gate: the member's access scope admits the naming site.
        // Callability gate on the same closure so every enumeration loop in
        // this walk (local, plugin-namespace, cross-file) shares it: an
        // anonymous sub (`*__HM_DEDUP = sub () {0}`) is a symbol in the
        // class but not a name a method call can ever spell.
        let visible = |sym: &Symbol| {
            crate::model::conventions::is_callable_sub_name(&sym.name, self.names())
                // A lexical sub/method (`my sub` / `my method`) is scoped to
                // its block, not the class: it never dispatches by name on an
                // MRO and is invisible cross-file. The point-aware `&name`
                // lane (`complete_lexical_methods_at`) owns offering it.
                && !matches!(&sym.detail, SymbolDetail::Sub { lexical: true, .. })
                && site.may_name(sym.flags, class_name)
                && self.lives_in(sym, space)
        };

        // The asker's own file is the project's, whatever its record says.
        let here = MemberPlace { declared: FileRole::Workspace, depth };
        let there = |path: &crate::util::canonical_path::CanonicalPath| MemberPlace::in_file(module_index, path, depth);

        // Local methods in this class
        for sym in self.symbols.every() {
            if matches!(sym.kind, SymKind::Sub | SymKind::Method) && !sym.flags.stands_behind() {
                if self.symbol_in_class(sym.id, class_name)
                    && !seen_names.contains(&sym.name)
                    && visible(sym)
                {
                    seen_names.insert(sym.name.clone());
                    let defining = if class_name != original_class { Some(class_name) } else { None };
                    let display_override = sym.presentation.display;
                    candidates.push(CompletionCandidate {
                        label: sym.offered_as(spelled),
                        kind: sym.kind,
                        is_static: sym.flags.contains(SymbolFlags::STATIC),
                        detail: Some(self.method_row(original_class, &sym.name, defining, module_index)),
                        insert_text: None,
                        sort_priority: PRIORITY_LOCAL,
                        additional_edits: vec![],
                        import_fact: None,
                        display_override,
                        member_rank: here.rank(sym.flags),
                    });
                }
            }
        }

        // Local entities bridged to this class. Bridging is the sole
        // filter; entity packages can differ from `class_name` (a helper
        // Method whose package is `Mojolicious::Controller` surfacing from
        // a `Mojolicious` query when the namespace bridges both).
        let _ = self.for_each_entity_bridged_to(class_name, |sym| {
            if !matches!(sym.kind, SymKind::Sub | SymKind::Method)
                || seen_names.contains(&sym.name)
                || !visible(sym)
            {
                return std::ops::ControlFlow::Continue(());
            }
            seen_names.insert(sym.name.clone());
            let defining = if class_name != original_class { Some(class_name) } else { None };
            let display_override = sym.presentation.display;
            candidates.push(CompletionCandidate {
                label: sym.offered_as(spelled),
                kind: sym.kind,
                is_static: sym.flags.contains(SymbolFlags::STATIC),
                detail: Some(self.method_row(original_class, &sym.name, defining, module_index)),
                insert_text: None,
                sort_priority: PRIORITY_LOCAL,
                additional_edits: vec![],
                import_fact: None,
                display_override,
                member_rank: here.rank(sym.flags),
            });
            std::ops::ControlFlow::Continue(())
        });

        // Cross-file entity + own-class method collection.
        if let Some(idx) = module_index {
            // Two sources of candidates:
            //   (1) Plugin entities reached through bridges (helpers,
            //       routes, tasks, etc. — explicit `Home::Class(X)`
            //       declarations from PluginNamespaces across the
            //       workspace).
            //   (2) The cached module whose primary package IS
            //       class_name (real CPAN/user-defined methods on the
            //       class itself).
            // Collect into a temporary list to avoid borrow-checker
            // issues with the closure capturing &mut seen_names/candidates.
            // (name, label, kind, detail, display, is_static): the label is
            // read off the bridged symbol here, where it is in hand.
            type Bridged = (String, String, SymKind, Option<SymbolDetail>, Option<HandlerDisplay>, bool, Option<MemberRank>);
            let mut bridged: Vec<Bridged> = Vec::new();
            idx.for_each_entity_bridged_to(class_name, &mut |_mod, cached, sym| {
                use std::ops::ControlFlow;
                if !matches!(sym.kind, SymKind::Sub | SymKind::Method) {
                    return ControlFlow::Continue(());
                }
                if !visible(sym) {
                    return ControlFlow::Continue(());
                }
                bridged.push((
                    sym.name.clone(),
                    sym.offered_as(spelled),
                    sym.kind,
                    Some(sym.detail.clone()),
                    sym.presentation.display,
                    sym.flags.contains(SymbolFlags::STATIC),
                    there(&cached.path).rank(sym.flags),
                ));
                ControlFlow::Continue(())
            });
            for (name, label, kind, detail, display_override, is_static, member_rank) in bridged {
                if seen_names.contains(&name) { continue; }
                seen_names.insert(name.clone());
                let is_method = kind == SymKind::Method
                    || matches!(detail, Some(SymbolDetail::Sub { is_method: true, .. }));
                let kind = if is_method { SymKind::Method } else { SymKind::Sub };
                let defining = if class_name != original_class { Some(class_name) } else { None };
                let row = self.method_row(original_class, &name, defining, module_index);
                candidates.push(CompletionCandidate {
                    label,
                    kind,
                    is_static,
                    detail: Some(row),
                    insert_text: None,
                    sort_priority: PRIORITY_LOCAL,
                    additional_edits: vec![],
                    import_fact: None,
                    display_override,
                    member_rank,
                });
            }
            // (2) Real methods on class_name's own cached module — EVERY
            // file declaring the class (a reopened package's methods live
            // across the set; `seen_names` keeps child-shadows-parent).
            for cached in idx.visible_def_candidates(class_name, Acquire::Land) {
                let present = idx.symbols_present(&cached);
                for sym in present.symbols().every() {
                    if !matches!(sym.kind, SymKind::Sub | SymKind::Method) || sym.flags.stands_behind() { continue; }
                    if sym.package.as_deref() != Some(class_name) { continue; }
                    if seen_names.contains(&sym.name) { continue; }
                    if !visible(sym) { continue; }
                    seen_names.insert(sym.name.clone());
                    let is_method = sym.kind == SymKind::Method
                        || matches!(sym.detail, SymbolDetail::Sub { is_method: true, .. });
                    let kind = if is_method { SymKind::Method } else { SymKind::Sub };
                    let defining = if class_name != original_class { Some(class_name) } else { None };
                    let detail = self.method_row(original_class, &sym.name, defining, module_index);
                    let display_override = sym.presentation.display;
                    candidates.push(CompletionCandidate {
                        label: sym.offered_as(spelled),
                        kind,
                        is_static: sym.flags.contains(SymbolFlags::STATIC),
                        detail: Some(detail),
                        insert_text: None,
                        sort_priority: PRIORITY_LOCAL,
                        additional_edits: vec![],
                        import_fact: None,
                        display_override,
                        member_rank: there(&cached.path).rank(sym.flags),
                    });
                }
            }

        }
    }

}

/// The code naming or writing a member: the class it is written in
/// (`None` for free-standing code) and every class that class descends
/// from, walked once so each member's access scope is a set lookup. The
/// one answer to whether a site reaches a member its scope guards.
pub(crate) struct NamingSite<'a> {
    class: Option<String>,
    lineage: HashSet<String>,
    /// Where the language's protected reach is the whole lineage
    /// (`FamilyReach::Lineage`), the walk that asks whether a declaring
    /// class descends from the site's, and its answers by declaring class.
    below: Option<(&'a FileAnalysis, Option<&'a dyn CrossFileLookup>)>,
    descends: std::cell::RefCell<HashMap<String, bool>>,
}

impl<'a> NamingSite<'a> {
    /// Code outside every class: it names public members only.
    pub(crate) fn outside() -> Self {
        NamingSite { class: None, lineage: HashSet::new(), below: None, descends: Default::default() }
    }

    /// Code written in `class` (`None`: outside every class), its lineage
    /// the MRO walk every other ancestry question takes, and its reach the
    /// family reach of `fa`'s language.
    pub(crate) fn in_class(
        fa: &'a FileAnalysis,
        class: Option<&str>,
        module_index: Option<&'a dyn CrossFileLookup>,
    ) -> Self {
        let Some(class) = class else { return Self::outside() };
        let mut lineage = HashSet::new();
        fa.for_each_ancestor_class(class, module_index, |c| {
            lineage.insert(c.to_string());
            std::ops::ControlFlow::Continue(())
        });
        let below = match crate::model::conventions::conventions_of(&fa.language).family_reach {
            FamilyReach::Descendants => None,
            FamilyReach::Lineage => Some((fa, module_index)),
        };
        NamingSite { class: Some(class.to_string()), lineage, below, descends: Default::default() }
    }

    /// Is `class` the site's class or one it descends from?
    pub(crate) fn in_lineage(&self, class: &str) -> bool {
        self.lineage.contains(class)
    }

    /// May this site name a member of `declaring` with these flags?
    pub(crate) fn may_name(&self, flags: SymbolFlags, declaring: &str) -> bool {
        self.admits(flags.access_scope(), declaring)
    }

    /// Does `scope`, guarding a member of `declaring`, admit this site?
    /// A member's access scope says who names it, its set scope who
    /// writes it.
    pub(crate) fn admits(&self, scope: AccessScope, declaring: &str) -> bool {
        match scope {
            AccessScope::Anywhere => true,
            AccessScope::Class => self.class.as_deref() == Some(declaring),
            AccessScope::Family => self.in_family(declaring),
        }
    }

    fn in_family(&self, declaring: &str) -> bool {
        if self.lineage.contains(declaring) {
            return true;
        }
        let (Some(class), Some((fa, module_index))) = (self.class.as_deref(), self.below) else {
            return false;
        };
        if let Some(&hit) = self.descends.borrow().get(declaring) {
            return hit;
        }
        let hit = fa.class_isa(declaring, class, module_index);
        self.descends.borrow_mut().insert(declaring.to_string(), hit);
        hit
    }
}

/// What a call or a construction runs, as `FileAnalysis::called_member`
/// answers it.
pub enum CalledMember<'r> {
    /// The member of this name.
    Named(std::borrow::Cow<'r, str>),
    /// One the language gives every class, which asking again by name may
    /// not find (`RootReach::Construction`).
    Root(&'static RootMember),
}

impl<'r> CalledMember<'r> {
    /// Its name, where something in the source may declare it.
    pub fn name(self) -> Option<std::borrow::Cow<'r, str>> {
        match self {
            CalledMember::Named(name) => Some(name),
            CalledMember::Root(_) => None,
        }
    }
}

/// How the class that answered a member resolution has the member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeldBy {
    Declaration,
    Import,
}
