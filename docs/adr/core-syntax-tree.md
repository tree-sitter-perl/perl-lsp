# ADR: The core syntax tree

tree-sitter's tree is the wrong shape to analyse on. `Node::parent` descends
from the root on every call (`ts_node_child_with_descendant` at each level),
so its cost is linear in each level's width, and the sibling steps go through
it. `start_position` is recomputed per call. A `Node` carries no identity a
fact can be keyed by. Every feature that needed to navigate or re-find a node
grew its own answer to that: a per-use parent climb, an index keyed by span
or by spelling, a pass of its own over the tree.

The cost showed up on Webmin (2026-10-31): flat `package main` files with
450–750 top-level statements, where each `parent()` scans hundreds of
siblings. Between 0.8.0 and 0.9.0 the per-use helpers added by several
features (`conditional_arm`, `enclosing_block`, `list_assignment_target_of`,
`is_access_base`, …) took `parent()` from ~60k to ~150k calls on three files,
56% of a 23% build-time growth (callgrind; per-merge table in the project's
`design/webmin-check-slowdown.md`).

## Decision

Each parse gets one flat preorder array, built by a single `TreeCursor`
pass (`src/cst/syntax.rs`). A node's id is its index. The structure lives
in the tree itself, and so do the facts consumers keep per node; nothing
that answers "where is this node" is built beside it.

- **Parent is a load.** Each entry stores its parent's id. Ancestors,
  `prev_sibling` (the preorder predecessor climbed back to the parent's
  level, O(depth)) and the parse's root follow from it.
- **A subtree is an id interval.** Each entry stores its subtree's end id
  and its end byte, so "everything under this node" is `id..end`. A node's
  *site* is the head of the same-range chain it sits in (a node and the
  parent it fills exactly); a fact about a range lives on its site, and the
  sites holding a node are its enclosing sites.
- **Facts are a half of the tree.** `NodeFacts<T>` is a consumer's facts
  per node, in node order, one slice per node, kept apart from the
  structure so a walk can hold node handles while it writes its own
  per-fact state. The pack extractor's captures are its first facts
  (`docs/adr/capture-vocabulary.md`); beside the tree it keeps only match
  → captures, because a match spans nodes.
- **Kinds are a column.** Each parse keeps its nodes' kind ids in a `u16`
  array of their own, so "every node of these kinds under here" is a scan
  of two bytes per node over an id interval, not a walk. Chain typing's
  passes and `find_local_sub_body` read the tree this way, and the
  builder's method-call sites (invocant and argument nodes per `MethodCall`
  ref) are node facts.
- **A raw node maps to its id by identity, not position.** The preorder is
  tree-sitter's descendant order and start bytes never decrease along it,
  so `id_of` binary-searches the start byte and then matches tree-sitter's
  node id among the nodes starting there. A zero-width MISSING node stays
  distinct from its same-start neighbours, and a node of another parse
  never matches.
- **A forest, not a tree, per build, read as one file.** The Perl builder
  also parses each `s///e` replacement as code over the file's bytes,
  because the grammar reads that code as an interpolated string.
  `SyntaxForest` holds every parse and answers a node from the one that
  holds it; a node no registered parse holds is a bug (debug builds stop on
  it). Each injected parse is a fact on the host node it replaces, and ids
  run on across parses, so one `NodeFacts` covers the forest. A file-order
  read (`file_nodes_of_kind`, the builder's `file_matches` for queries) puts
  each injected parse where its replacement node stood and drops the host's
  string reading of it, so a post-walk pass sees replacement code the way
  the walk does. `find_local_sub_body` scans one parse, and the place
  survey visits every parse whole.
- **Lazy where a consumer may not need it.** Query predicates (`#parent?`,
  `#ancestor?`) take the forest through a closure, so a pattern without
  structural predicates never builds one; the pack extractor builds its
  forest on the first match that asks.

- **A child knows its place.** Which element of its parent a node is, and
  whether it is the last, are read off the node (`element_index`,
  `is_last_element`), never found by listing the parent's children: asked of
  every argument of a call, a listing costs the square of the call.
- **A climb is made once.** An answer that is the same for every node on the
  way up (the arm a node is in, where the value it ends really ends) is kept
  for each node passed (`Climbed`, `SyntaxForest::value_end`), so the next
  node to ask stops at the first one that knows. A chain of N operators or
  `elsif`s is N levels deep, and a climb per level is N².
- **A query runs in windows.** A tree-sitter cursor keeps one match open per
  level for a pattern that starts at a kind that nests in itself, so a chain
  of N costs it N². `build/query_run.rs` is the one runner: it starts a
  pattern at each node of every 64th level with a start depth of 64, and
  each match is met once, by the window its root is in. A pattern must
  therefore be rooted at one node of a named kind; the document and a
  plugin's patterns fail to load otherwise (`query_predicates::check`).
- **A repeated child is one step of a pattern, never two.** `(x (a) (b))`
  over a node with N of each is N² matches. A fact stated among repeated
  children is a tag on the parent instead (`docs/adr/capture-vocabulary.md`),
  and `query_siblings_tests` refuses a pattern with two repeatable steps.

`layering_tests::tree_steps_go_through_the_syntax_tree` counts raw
`parent` / sibling / `child_with_descendant` steps under `cst`, `build/` and
`lsp/`. The sites left are cursor-time (one climb per request), `Path`
reads, or the C++ reparse's own trees. It only shrinks.

## Cost

One entry per CST node for the length of one file's build, freed when the
build returns; never resident, never persisted. An entry today is the raw
node plus a parent id, a subtree end id and its start and end bytes (48 B).
Webmin, all 1,397 files, single thread (2026-10-31, at 40 B): 3.38 M nodes,
the largest file 141k nodes (5.6 MB; 6.8 MB at 48 B), and the cursor pass
costs about 0.4 s against 2.3 s of parsing.

## Where it goes next

The entry keeps the raw node as the migration hatch: every reader not yet on
the tree still gets a `Node`. Fields move into the entry as their readers
port, and the node goes with the last raw reader:

- kind, field-in-parent, flags (named / extra / error / missing), end
  points, and next sibling as a load (`end` is its id), with the typed
  wrappers in `cst.rs` moving from `Node` to a `SyntaxNode` handle;
- the indices built off the tree retire as their consumers move:
  `PlaceDisturbanceIndex`'s spelling keys.
