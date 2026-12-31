# ADR: The cursor Slot — one taxonomy, per-language detectors

Status: accepted (design).

## Context

Two parallel slot-detection systems answer the same question — "what kind
of hole is the cursor in" — with no shared vocabulary: Perl's
`cursor_context.rs` (method position, hash key, import list, dispatch
arg-0, sig-help) and the pack languages' `cursor_sentinel.rs`
(sentinel-reparse member access, trigger-char gate, in-scope half). Every
consumer (completion handler, sig-help, the access filter slice E threaded
awkwardly) branches per-language and re-derives slot facts. This is the
N-path disease one tier above resolution — the same shape the CandidateSet
fixed — and it blocks type-constrained completion, which needs a typed
slot to hang on.

The CandidateSet ADR's honest boundary is unchanged: slot detection stays
OUTSIDE the resolution seam (it decides WHICH question to ask, never where
names come from). This ADR gives that boundary a shape.

## Decision

One closed vocabulary — `Slot` (cursor tier, no tree-sitter in consumers):

```rust
enum Slot {
    /// obj.| obj->| $x->|  — wants: entity content (members of receiver)
    Member { receiver: ReceiverCtx, op: MemberOp },
    /// $h->{| — wants: keys of the owner
    Key { owner: OwnerCtx },
    /// bare identifier — wants: the visible-universe projection (complete())
    Identifier { prefix: String },
    /// use Foo qw(|  /  #include "|  — wants: the named surface / headers
    Import { module: Option<String> },
    /// use |  /  Foo::| drill — wants: complete_modules() / sub-packages
    ModulePath { prefix: String, typed: String },
    /// FOO x; — a type is expected here
    TypePosition { prefix: String },
    /// f(a, |) and `x == |` — wants: sig-help AND (future) type-constrained
    /// candidates. Carries the slot's EXPECTED TYPE when derivable.
    ArgPosition { callee: Option<CalleeCtx>, index: usize },
}
```

- **`detect_slot(doc, point) → Slot`** answers the identity question
  (Member/Key/Identifier/Import/ModulePath); `detect_call_slot` answers
  the orthogonal arg-position question sig-help needs. Per-language
  detectors live BEHIND both (Perl's = today's `cursor_context` logic,
  pack's = today's `cursor_sentinel` logic — re-expressed outputs, NOT
  rewritten internals). Consumers switch on `Slot`, never on language.
- **A call with no closer goes on after its last token.** The space in
  `shop_total 1, |` belongs to no node, so the Perl detector starts from the
  last token written before the cursor, comments skipped, and a call written
  without parentheses holds the cursor on that line, or on any after a comma
  (`cursor_context::Cursor`). Which parameter the argument fills is
  `parameter_filled`, for signature help, a handler's arguments and
  `expected_type` alike. A block or handle written ahead of the arguments
  with no comma (`first { … } @a`, `print {$fh} @a`) is the first argument.
  Inside such a block the cursor writes statements, not arguments.
- **A pack identity is a `ModulePath` on the `UseModule` arm** when the
  cursor sits in a capture that spells one (`Capture::identity_spelling`):
  an import (`use Vendor\Pa|`, `import os.pa|`), or a class reference
  written absolute (`new \Vend|`). A relative reference resolves against
  the file first, an imported member (`from a.b import C|`) is no module,
  and a relative import names the file's own package, so none of those
  is one. The prefix comes from the sentinel reparse
  (`cursor_sentinel::identity_prefix`, on the request's one
  `SentinelParse`), so it is read from the pack's own captures, never
  from text. When the listing has nothing for it, completion falls back
  to the bare word typed.
- **Each Slot variant declares its candidate question**: Identifier/
  ModulePath → CandidateSet projections; Member/Key → the entity-content
  seams (`Member`/`ReceiverGated`/keys); Import → the named
  module's surface + the import affordance (`ImportFact` composition).
  The slot picks the question; the seams answer it. No slot ever
  enumerates names itself.
- **`RuntimeWord` is a position no name can stand in**: a pragma's import
  list (`use feature '|'`, `no warnings '|'`), a version (`use v5.|`), a POD
  command (`=|`). The slot says which vocabulary (`RuntimeVocabulary`); the
  language's conventions list its words (`LanguageConventions::runtime_words`),
  each list checked against the core POD that documents it
  (`builtins_pod_tests.rs`). The slot also carries the span an accepted word
  replaces, since the words hold `:`, `.` and `=`, where a client's own idea
  of a word stops. A caret name (`${^MA|}`) carries one for the same reason.
- **`Class` is a slot that takes a class** (`use parent '|'`, `with '|'`,
  `$x->isa('|')`), because the language or a plugin declares it one
  (`class_names()`, `docs/adr/plugin-system.md`), never because of how the
  word in it looks. The build reads the same table, for the parent edges and
  the class references of the finished text, so what a slot completes to and
  what its words resolve to can't drift. The query below finds the import list
  or the call around a quoted word; which argument of the call it is, is
  counted from that, and what the call runs is asked of the analysis
  (`FileAnalysis::takes_a_class`). An argument no row takes a class at is any
  code. The candidates are the loadable modules plus the file's own packages:
  always in a call, and in an import list where the module can find one it did
  not load, `base` always and `parent` after `-norequire`. The package at the
  cursor is one of them where it does not inherit from the class.
- **`Jump` carries its labels**, as `Label` does: which labels `next` or
  `goto` reaches is a question about the tree around the cursor.
- **Where those positions are is a query document's answer**
  (`queries/perl/cursor-positions.scm`, read by `build::cursor_positions`):
  a capture names each one, and the node gives the span an accepted word
  replaces. It runs over the buffer finished at the cursor, never over the
  line as text: a placeholder goes in, and where a quote or brace is still
  open, its closing one and a `;`. So a list whose statement starts on
  another line is one, and `next` in a comment is not. The names of the
  modules `use`, `no` and `require` load are found the same way. Two parses
  at most, one more inside a version, which only a digit goes on with, and
  up to three more behind one colon of a `::`, which only the other goes on
  with. One token holds several words with no node of their own, the text of
  a `qw`; the word is cut out at its blanks. One position is not found: the
  `=end` of a `=begin` region nothing closes yet, which the POD grammar
  reads as an error with no command in it.
- **The list of a loaded module that exports nothing is no `Import`.** What
  `use overload '+' => '|'` or `use vars qw($|)` takes is whatever the
  module's `import` makes of it, so the detectors behind this one read it as
  the code it is. A module not loaded yet stays an `Import`.
- **`Slot::expected_type()`** — the type-constrained completion hook:
  `ArgPosition` (what the parameter at the index takes, whichever file
  declares the sub: `FileAnalysis::taken_type`) and comparison-shaped slots
  (`op_type == |` → the field's DOMAIN) return the expected type;
  everything else `None`. Completion lifts each candidate whose value
  `suits` it: every defined arm fits, a subclass under its class included.
  That is a ranking, not a proof, so an undef arm or an open value's `…`
  is passed over where a warning would stop.

## Loose-coupling / undo story (per the standing forks convention)

Additive: `Slot` is a new enum; the detectors keep their files and
internals; consumers migrate handler-by-handler with behavior byte-guards
(completion outputs identical on fixtures). Undoing = deleting the enum
and re-inlining the two detector calls — no serialized state, no
EXTRACT_VERSION change. If a genuine fork arises mid-implementation
(e.g. ReceiverCtx's shape), pick loose, log in `docs/open-forks.md`.

## Non-goals

- No new completion behavior in the migration slice (byte-identical).
- No type-constrained ranking yet (the stub is the deliverable).
- Perl's sig-help internals stay put; only their slot verdict routes
  through `detect_slot`.
