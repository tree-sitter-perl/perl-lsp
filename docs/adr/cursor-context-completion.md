# ADR: Pack-language completion — in-scope symbols + sentinel-reparse member access

Completion has two halves, and they split cleanly along the
language-agnostic / cursor-context line. The Perl path (`cursor_context.rs`,
rule #6) answers both at once with a Perl-specific tree walk. Pack
languages (the query-driven tier) get them as two independent pieces, so
no Perl semantics leak in.

## Half 1: in-scope symbols — no cursor context

`symbols::in_scope_completion(analysis, point)` lists every symbol visible
from the cursor: top-level defs (functions/classes/packages, globally
addressable) plus the locals/params/members a scope on the cursor's
lookup chain binds (`FileAnalysis::bindings_seen_from`, so a Python
method is not offered its class body's names). The client filters by
the typed prefix — names are stored verbatim (sigils and all), so
`$sn` → `$sner`/`$snerful` and `box.`'s prefix matching are the
editor's job, not ours. This is pure `FileAnalysis` (`scope_at` →
`lookup_chain` → `bindings`); zero per-language code, no tree.

It is the fallback whenever the cursor is not a member access.

A local a write declares for its whole body (php's, python's and R's,
`SymbolFlags::SCOPE_WIDE`) binds from the top of that body, but is offered
only below its first write in the body that writes it, as Perl offers a
`my` below its declaration (`FileAnalysis::in_completion_view`). A body
nested in it runs later, so there the local is offered wherever it is
written; a python function is offered the module globals written below it.
Binding, goto-def and types keep the scope-wide view. In a loop, a local
first written further down the body is offered at its top too, where a
later pass carries it: the loop's head join for the local is a write that
reaches there (`docs/adr/cfg-tier.md` §Loops).

### Names other files declare

Where a language imports by name (`LangPack::imports_source` is not empty;
php today), the word typed is also completed from every other file:
`CandidateSet::complete_names`. Three parts answer, each with what it
already knows:

- **Which names may stand here** is the document's: the reference capture
  the finished buffer mints at the cursor (`CursorDocument::name_at`). A
  `@ref.type` token takes classes, a `@ref.call` functions, a
  `@ref.constant` any of the three tables, since a word alone may yet
  become `Dog::` or `dog()`. A declared name and a variable mint none of
  them and get nothing.
- **Which names there are** is the index's (`for_each_filed_name`): each
  held file's names with their table, minted at registration, then what the
  dependency map places unread. Nothing lands and nothing is parsed.
- **How the name is written** is the use-map's
  (`FileAnalysis::spelling_at`): as whatever already reaches it (its
  namespace, a `use` row, that row's alias), else by its leaf with a new
  import, else, where the leaf already means something this file declares or
  reads, whole (`\Zoo\Dog`). An import never changes what other code in the
  file says.

Where the import goes and how it is spelled is `queries/<lang>/imports.scm`,
read by `build::import_site`: under the last import before the cursor, or
under what opens the file or the namespace section the cursor is in.

## Half 2: member access — the crux is the erased operator

At the instant a user triggers completion the buffer reads `box.` /
`box->` / `obj.` — a member access with **no member**. tree-sitter
produces an `ERROR` and the typed `field_expression` / `attribute` node
the rest of the engine speaks never forms; `box.` and `box->` parse to a
byte-identical `(ERROR (identifier))`, so even `.` vs `->` is gone. A query
can't match a node the parser never built, and a node-walk has nothing to
climb. Every production server normalizes the buffer instead (clangd's
completion token, rust-analyzer's dummy-identifier insertion, pyright's
recovery parser) — none read the broken tree.

### The seam: sentinel reparse (`cursor_sentinel.rs`)

A member of the reparse family (`cpp_reparse.rs`, `reparse.rs`): a source
edit + reparse + span remap. The others fix a parse corrupted by a
*declaration* (a macro, a prototype); this one fixes a parse corrupted by
*incompleteness*. Splice a placeholder identifier (`__CURSOR__`) at the
cursor so the access becomes syntactically complete, reparse, find the
placeholder, and take its member node's receiver (`named_child(0)`).

The production entry point folds the receiver step and the type
resolution together; a test-only `Receiver{text,start,end,arrow}` probe
isolates just the sentinel mechanics for assertions:

```rust
pub fn sentinel_parse(parser, cfg, src, written_tree, cursor) -> Option<SentinelParse>
pub fn member_completion_ctx(&SentinelParse, cfg, analysis, module_index, completed) -> Option<MemberCompletionCtx>
pub struct MemberCompletionCtx { receiver_type: Option<InferredType>, op_fix: Option<(Span, String)>, op: MemberOp }
```

`detect_slot` takes one `SentinelParse` per request and hands it to every
arm that reads the finished buffer (member, identity, domain comparison),
so a completion pays one reparse whichever arm answers.

**Half-typed brackets.** A call the user is still writing has no closer
(`f(a, ti|`), so the plain splice can leave the sentinel in an ERROR with no
call around it, or in a list that swallowed the code after it. When the plain
parse has an error, `sentinel_parse` finds the innermost declared open bracket
before the cursor that nothing closes (one descent from the root to the
sentinel, reading each node's children before the cursor right to left and
descending only into subtrees that hold an error) and reparses once with
`__CURSOR__ <closer>`. The retry is kept only when that open and the spliced
closer are children of one non-ERROR node and the closer is not MISSING;
anything else keeps the plain parse. No arm-specific accept: the outer brackets
belong to the code after the cursor. Which tokens pair is the document's `#recover-pair!` declaration
(`pack-vocabulary.md`).

**A statement with no end.** PHP reads `$this->|` above `$x = 1;` as
`$this->$x`, and above `foo();` as `$this->foo()`, so the sentinel is thrown
into an ERROR and no member is being named. When the sentinel sits right in
an ERROR and no bracket is open, the one retry splices the token the document
declares with `#recover-end!`, and is kept when the sentinel is no longer in
an ERROR. C++ and Python declare none: their grammars keep the sentinel as
the member in this shape. A closed bracket whose list still sits right in an
ERROR (`$x = new Cart(1, |` above another statement) gets the end token too,
the one case of a third parse. Counters:
`cursor.recovery.retry`, `cursor.recovery.rejected`. Known hole: cpp
`g(a, |` with no `;` before the `}` retries into a tree whose call is right
but whose enclosing `void f() {…}` reads as a declaration with an initializer
list. No cpp arm reads that tree today; pack signature help must, with it as
its first test.

**The call around the cursor.** Signature help reads it off the same finished
buffer (`cursor_sentinel::call_at`, on `CursorDocument::call_around`): the
innermost `@arity.args` past its callee token, how many arguments before the
cursor's are passed by place, and the cursor's own `@arity.label`. Where the
sentinel broke the arguments (`f(1|)`) or may not be spliced (`f("a|")`), the
written buffer states the call instead. The callee resolves as it does for
named-argument completion, held answer included (`on_callee`). A pack serves
the verb when its document mints `@arity.label` (PHP, Python): a language that
passes arguments by name and does not say so would light the wrong one.

Two properties make it cheap and exact:

- **Free anchor.** The splice lands *at* the cursor, strictly after the
  receiver, so every receiver byte offset is identical in patched and
  original source. The `SpliceMap`/`AnchorMap` the other reparse siblings
  must carry, this one gets for free — no remap.
- **Incremental.** The splice is a pure insertion, so the `InputEdit` is
  exact: tree-sitter reparses only the damaged region around the cursor,
  reusing the document tree `document.rs` already holds.

Which node is a member access is the language's query document's answer,
never a table: the sentinel runs the pack's compiled document over the
reparse (`query_extract::CursorDocument`) and takes the match whose
`@ref.member.value` / `@ref.member.call` token holds the sentinel. Its
`@member.recv` is the receiver, its `@member.op` the operator token, and a
receiver that is itself an access (`a.b.`, `f().`, `$x->m()->`) is typed by
the same read, one hop at a time. `LanguageDriver::lang_pack(language)`
maps a driver id to its `LangPack`; `None` means the language gets
in-scope completion only. The "don't splice into strings/comments" set
(`skip_kinds`) and the receiver peel are still pack tables.

### What an operator offers

A member written after an operator lives in some of the language's member
namespaces (`member-kinds.md`), and the document says which: `@space.<name>`
on the operator token. php's `->` and `?->` reach an object's methods and
properties, `::` a class's methods, constants and static properties, and a
`#set! member.word` on the same pattern adds a word that names no member
(`Foo::class`). A token that states none (C++, Python) offers every
namespace. Each namespace is gathered on its own
(`complete_members_for_class`), so a child shadows its parent within a
namespace and php's `count()` and `$count` are two members.

Two marks on the operator's namespaces (`capture-vocabulary.md`) shape what
is offered. php's `::` reaches methods `.forward`: an instance method is
offered only where the call would run on the object the cursor's code runs
on, an instance method (or a closure in one) of the receiver's class or one
it extends (`NamingSite::in_lineage`); elsewhere only static methods, since
`Foo::m()` on an instance method is an Error. Whether the cursor's code runs
on an object is the extractor's per-scope fact (`Scope::runs_on`, read
through `FileAnalysis::runs_on_at`), the same one the `@ref.receiver` token
reads, so a static method's body offers only static methods. A class left
with nothing reachable still answers the operator's words (`Foo::class`).
C++ states no `::` member access, so its `Foo::` is a qualified path and
`&Foo::m` is unaffected. php's `::` reaches static properties `.spelled`:
every member of a `.spelled` namespace, inherited and bridged ones
included, is listed and inserted as declared (`$count`, the symbol's
`listed_name`, minted by `@def.field.spelled`; `Symbol::offered_as`). Every
member item replaces the member as written up to the cursor, from the
`@member.spelled` token where the document states one (`Foo::$` parses the
`$` into the member), so `Foo::` and `Foo::$` both complete to
`Foo::$count`. A site whose member is written spelled reaches only the
operator's `.spelled` namespaces, and no words: `Foo::$` offers static
properties, never `class` or a method.

### A receiver the written buffer leaves untyped

The receiver types on the document's analysis of the buffer as written.
At the end of a block, `Foo::` / `parent::` parse as an `ERROR` and no
pattern says what `Foo` is, so nothing types it. Then the receiver types on
an analysis of the buffer the sentinel finished (`completed`), which is the
same document over the same receiver bytes: no second resolver of class
spellings. It costs one analysis of the file, paid only when the written
buffer has no answer AND failed to parse the access: the receiver through
its operator is, sits in, or holds an `ERROR` node of the written tree.
A site the written buffer parsed was matched there already, so the
finished buffer would type it no differently; an untyped `$u` in `$u->go()`
stays untyped without the second analysis. Ungated, that analysis ran for
every untyped receiver and took the composer completion census from 899 s
to 1,209 s.

The finished buffer's analysis is made once per request
(`SentinelParse::finished`, counter `cursor.finished_analysis`) and every
arm that needs it reads that one. The label arm is the other reader: a call
the user has not closed (`connect(host: 'h', |`) usually leaves no call ref
in the written analysis, so `cursor_sentinel::call_labels` reads the callee
(`FileAnalysis::callee_at`) on the written analysis first and, only where
that has none and the written tree read the callee through the cursor as an
error, on the finished one. The labels resolve at detection against the
analysis that named the callee, since the callee's symbol lives there, and
`Slot::Label` carries them resolved.

That finished analysis is a whole-file analysis (230 ms on laravel's
152 KB `Builder.php`), and before the index lands it is the only thing that
can name an unclosed call's callee. So an open document holds the callee it
resolved there, as it holds its stable outline (`DocCursor`, on
`Document`, counter `cursor.held_callee.hit`): the answer is reused while
the text up to the callee's end and the text from the cursor on are
unchanged, which is exactly typing the call's arguments. Only the callee
and its labels are held; the labels already used and the one being written
are read afresh each keystroke. A written-buffer answer is never held, and
is always tried first, so an answer the index can give replaces the held
one. The index landing adds files and takes no declaration away, so a held
answer stays right until the call head or the text after the cursor changes,
though not always the richest the index could now give.

### The analysis an edit left behind

A pack language swaps an edit's text and tree in at once and rebuilds the
analysis after the typing settles (150 ms, `spawn_debounced_rebuild`).
Editors ask for members on the trigger character itself, so the document's
analysis is regularly the one from before the receiver was typed: nothing at
its span, and the list would fall to loose names, which a client keeps. So
`DocCursor::analysis_behind` rides the document's snapshot (`Document` sets
it by comparing the text the analysis was built from), and a site the
analysis cannot have read, for either reason, asks the finished buffer
(`SentinelParse::unread`): receivers and callees alike. That costs one
whole-file analysis, held like the callee above while the receiver and the
text after the cursor stay as they are; an untypable receiver is held too,
until the rebuild lands. The members then come from the document's analysis,
which knows every class but the one being changed right now.

### Receiver → members: tree-free, reusing the bag

The backend owns the tree work (it has the parser + cached tree); once it
has the receiver span it hands off to the language-agnostic half:

```
sentinel receiver span
  → expr_type_whole(span)            // the bag, via the @expr.read.var witness
  → InferredType::class_name()
  → complete_members_for_class(class)  // ancestor-walk methods + data fields
```

`complete_members_for_class` is the pack sibling of
`complete_methods_for_class`: methods come from the shared ancestor walk
(inheritance for free), data fields are the class's `Variable`/`Field`
symbols, and no `new` is synthesized — member access lists real members.
Members resolve to a class because the cpp pack's `@context.class` tags
class-body symbols with the class name (`symbol_in_class` reads `package`).

## Method rows

Listing a class's methods is a walk of names; saying what each one returns is
a solve per method, and on a large class that is all of the time the list
takes. So the model never types a list: a method's candidate carries its
`MethodRow` (the class asked, the method, the class declaring it) as
`CandidateDetail::Method`, for Perl and the packs alike. The last step of
every list, `finish_method_rows`, does one of two things with the rows it
kept (`MethodTypes`):

- `PerRow`: the row goes out as `Shop::Cart (from Shop::Base)` with the
  `MethodRow` in `data`, and `completionItem/resolve` types that one row. For
  a client whose `completionItem.resolveSupport` names `detail`.
- `InList`: every row is typed in one pass. For every other client, which
  shows a row only as it was listed, and for the CLI.

Both read `FileAnalysis::typed_rows`, so a row says the same either way. The
order of a list never reads a type: `sortText` is the tier, the member's rank
and its label. A row is typed from the document as it is when the client
asks, which may be some edits past the list; a closed document leaves the
row as it was listed.

## The protocol gate

`completionProvider.triggerCharacters` is the union of every served
language's `LanguageDriver::trigger_chars()` (cpp adds `.`; `->`/`::` ride
the existing `>`/`:`; php adds `$` for a variable and `Foo::$x`). The client auto-fires completion on the trigger and
names it in `CompletionContext` — a free "is-this-member-access" signal at
one slice-literal per language. It is a gate, not a solution: it never
carries the receiver, which is exactly what the sentinel exists to
recover.

## Why this shape

The five candidates (query `.scm` vocabulary, generic node-walk, lexical
text scan, sentinel reparse, protocol signal) were spiked in parallel. The
erased-operator crux eliminates the two tree-reading approaches on
incomplete input and demotes the lexical scan to a lossy heuristic we
declined to make load-bearing. Sentinel reparse is the one that *removes*
the damage rather than interpreting it, it reuses a seam the engine
already has, and its receiver→type→members tail is the same bag +
inheritance walk Perl uses. The protocol signal rides on top as the cheap
gate.

Deferred: inheritance across namespaces (qualified class names).
