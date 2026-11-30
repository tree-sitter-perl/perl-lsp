# ADR: Two-layer error recovery

During typing the document is almost always invalid. Two failure modes
destroy the structural skeleton (packages, imports, subs, classes), and a
single defense doesn't cover both.

## The two failure modes

### ERROR nodes swallow adjacent declarations

Typing `reduce` on a blank line creates an ERROR node that absorbs the next
`package MojoApp;` statement. Tree-sitter wraps the broken region; the
declarations are still children of the ERROR.

### Misparsing without ERROR nodes

```perl
$self->

sub hiThisWasDefinedBefore () {
}
```

Tree-sitter parses the dangling `$self->` as a `method_call_expression` whose
`method` field is empty (nothing consumed) rather than backtracking past the
blank line; `sub hiThisWasDefinedBefore` then parses as its own correctly-named
`subroutine_declaration_statement`. **No ERROR node** — the tree is
structurally valid but the method call is semantically empty.

## Decisions worth keeping

### Two layers, primary + insurance

**Layer 2 — the walk reads ERROR regions** (`build/builder/visit_decl.rs`,
the `Kind::Error` arm) is the **primary** defense. An ERROR node is walked
like any other node: the declarations tree-sitter kept as its children
(`package`, `use`, `sub`, `method`, `class`) become real symbols, and the
expressions beside them become refs, scopes and anonymous-sub symbols. Every
downstream feature works on what was salvaged.

Two consequences are load-bearing:

- **No pass meets a node the walk skipped.** The passes that run after the
  walk scan the whole tree (`assemble_joins`, the fold's scans, plugin
  pattern dispatch). A region the walk left out would hand them nodes with no
  scope and no symbol; a gate call's anonymous-sub operand inside one used to
  be minted with an empty scope stack.
- **Nothing inside an ERROR region is reported.** `FileAnalysis::unreadable`
  holds the parser's outermost error spans for every language
  (`cst::unreadable_spans`, one producer for the Perl builder and the pack
  extractor), and both diagnostics exits drop what starts in one
  (`lsp/symbols/diagnostics.rs::in_readable_text`). A name that fails to
  resolve there says the text is broken, not that the name is wrong. Hover,
  goto-def, references and completion read the salvage as usual.

**Layer 1 — Stable outline on `Document`** (`document.rs::StableOutline`) is
**insurance** for misparse-without-ERROR (failure mode 2). Per-Document
lightweight skeleton (packages / imports / subs / classes by name + line)
that survives parse degradation.

Layer 2 alone can't catch failure mode 2 (no ERROR node to recurse into).
Layer 1 alone is brittle (stale entries linger). Together they cover the
matrix:

| Scenario | Layer 1 | Layer 2 | Result |
|---|---|---|---|
| Normal typing, no loss | updates from current parse | not needed | correct |
| ERROR swallows `package` | keeps old entry | recovers from ERROR | both work; L2 primary |
| `$self->` eats `sub` decl | keeps old entry | can't help (no ERROR) | L1 saves it |
| User legitimately deletes a package | source-text validation drops it | n/a | correct |
| Mid-edit retyping `package Fo` | source-text check drops stale entry | n/a | correct |

### Stable-outline update rule: max-counts wins, source-text validates

After every parse, compare each category's count vs the stable outline:

- Current parse has ≥ the stored count → **update** from current parse.
- Current parse has fewer → **keep** the stored entries, but re-validate each
  against the source text. If the line at the stored row no longer starts
  with `package`/`use`/`sub`, drop it.

Source-text validation is what distinguishes "user is typing nearby and
tree-sitter misparsed" (line still says `package MojoApp;` — keep) from
"user deleted the package" (line now says something else — drop). Without
it, stable entries linger forever.

### Line-number drift is acceptable

When the user inserts/deletes lines, stored line numbers shift. Source-text
validation fixes this implicitly — we re-check the line range and
near-misses still validate. Approximate line numbers are good enough for
range queries (`find_use_insertion_position` cares which package range
contains the cursor, not exact rows). Don't add edit-tracking complexity for
this.

## Where this lives

- `src/build/builder/visit_decl.rs` — the `Kind::Error` arm of the main visit
  loop; `src/cst.rs::unreadable_spans` and `FileAnalysis::unreadable_at` for
  the region lane.
- `src/index/document.rs` — `StableOutline` struct, update logic in
  `Document::update`.
- Source-text validation reads `Document.text` directly; no separate
  invalidation channel needed.

## Cross-ref

Upstream parser improvements that would shrink Layer 1's load (preserve
`sub`/`use` inside ERROR, prevent `package` from being eaten as an argument)
aren't tracked in a dedicated gaps doc. They're not
blockers — Layer 1 is the right insurance to keep regardless.
