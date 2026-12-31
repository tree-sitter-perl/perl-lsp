# ADR: the capture vocabulary is a closed enum

A pack language's extraction is a query document plus a generic driver
(`query-extraction-rings.md`). The document owns syntax: which node is a
def, which token names it, which node opens a scope. The driver owns
meaning, and it reads meaning off the capture's name: `@def.sub`,
`@ref.call`, `@flow.target`. The capture name is the whole contract
between the two, so the set of names is a vocabulary both sides must agree
on.

## Decision: one enum is the vocabulary

`query_extract/vocab.rs` declares `Capture`: one variant per capture
family, each carrying a sub-enum of exactly the suffixes the documents
use, named `<Family>Cap`. The families that name an entity kind stay
typed past the driver: `DefCap` is `SkelSymbol.kind` and `RefCap` is
`SkelRef.kind`, so the projection to `FileAnalysis` matches on the enum
too. The `Cap` suffix keeps them apart from the model's `RefKind` /
`SymKind`, which they project to.

Each enum's spelling table is written once, in a `spelled!` invocation,
which generates `parse`, `spelling` and `Display` from it. The two
directions cannot disagree.

## Decision: a capture name is read as text in one place

`Capture::parse` turns a name into a `Capture`. Nothing else reads a
capture name: the driver, the pack hooks and the projection all match on
the enum. A pack hook that depends on a kind takes the typed kind
(`default_name: fn(DefCap, Point)`).

No literal is read back out of the document. A construction
(`@expr.construct`) never names its constructor: it keys on the class its
receiver spells, and the constructor is whichever member of that class's
MRO carries the `CONSTRUCTOR` flag `@mark.constructor` mints
(`MemberKey::Constructor`). The `#eq?` that picks the constructor's name
stays in the document, where the grammar can check it, and nothing on the
Rust side spells it a second time.

## Decision: the vocabulary is checked when the query compiles

A compiled pack query (`CompiledPack`) carries its capture table beside
it, one `Option<Capture>` per capture id, built when the query first
compiles. A name outside the vocabulary fails the compile with
`unknown capture @<name>`, so a typo or an unlearned capture in a bundled
document fails that pack's tests instead of extracting nothing.

A name starting with `_` follows tree-sitter's predicate-only convention
(`@_const` under `#eq?`). It maps to `None`, and the driver never sees it.

A `#set!` directive carries a word no node of the match spells, so its key
is vocabulary too (`SettingKey`): an unknown key, or one with no value,
fails the compile. `member.word` is a word the pattern's member operator
may be followed by that names no member (php's `Foo::class`), which
completion offers beside the members. `return.class` is the class an
`@expr.return.class` site makes its callable return, by identity (php's
`Generator` at a `yield`). `parent.class` is the class a `@parent.class`
site gives the declaration of its match for a parent, the same way (php's
`BackedEnum`, which no code writes).

## Decision: structural predicates are a closed set too

Core tree-sitter evaluates text predicates (`#eq?`, `#match?`,
`#any-of?`) and hands every other predicate to the caller unevaluated.
A document needs one more kind of filter: where a node sits. A member
read is a `field_expression` that is not a call's callee, and that fact
lives on the parent, which a negated field (`!arguments`) cannot test.

`build/query_predicates.rs` evaluates Neovim's structural forms, with
the same names and arguments: `#has-parent?`, `#not-has-parent?`,
`#has-ancestor?`, `#not-has-ancestor?`, each `@capture kind ...`, plus
`#is-kind?` / `#not-is-kind?` on the captured node itself. A wildcard
cannot exclude a kind, so a pattern that splits one slot by its kind (a
member receiver written as a bare name is `@member.recv.name`, any other
is `@member.recv`) states the name pattern with the kind and the other
with `#not-is-kind?`, and each match carries its fact. Every
node the capture holds must satisfy it. `check` runs when a query
compiles and fails it on any other predicate name, a malformed argument
list, or a kind the grammar lacks, because an unread predicate is a
filter that silently matches everything. `admits` runs per match, before
any capture is recorded. Both query runners use them: pack extraction,
and the Perl plugin patterns, where `#receiver-isa?` is the one predicate
deferred to query time.

## Decision: a fact among repeated children is a tag, not a sibling step

`(decorated_definition (decorator …) definition: …)` pairs every
decorator with the definition after them. Tree-sitter starts the pattern
once per decorator and carries each start past all the decorators that
follow, so the pattern costs the square of the list. The same holds for
any step that can match many children and is followed, unanchored, by
another step (`(parameters (identifier) … (positional_separator))`).

The fact is said by a pattern of its own, `(decorated_definition
(decorator …)) @tag.dataclass`, and the pattern that needs it asks:
`(#tagged? @node "dataclass")`, `(#not-tagged? @node "no_receiver")`. Tags are
answered after the document has run, so the order of patterns and nodes
does not matter; `vocab::tag_asks` refuses, at compile, a tag nobody
states and an asking pattern whose captures are read earlier than that. A
separator inside a list is captured alone and the reader of the list
applies it to its neighbours (`@arity.by_name`, `@arity.by_place`).

Ancestry is read by one descent from the walked root
(`child_with_descendant`), because `Node::parent` descends from the root
too and would repeat the walk per hop. Only patterns that carry a
structural predicate pay it.

## Decision: a def's name token and its written spelling are two captures

A def has three parts a document may capture: the node (`@def.<kind>`), its
name token (`@def.<kind>.name`), and, when the name token is only part of
what is written, the whole written spelling (`@def.<kind>.spelled`, php's
`$x` around `x`), which is the label a listing shows. It is the def-side
twin of `@ref.spelled`: the token keys and is rewritten, the spelling is
read.

A declaration's documentation is a match of its own: `@doc` on the comment
and `@doc.of` on the name token of the declaration it documents, the way a
`@mark.<flag>` states a fact about a name token. The document says which
comments document which declarations (php: a `/**` comment directly before
one); the pack's `doc` reads what the comment says, its description and the
types it states, once, under the names (template parameters, aliases) the
comments around it declare. What a tag or a comment-only type name means is
data (`queries/php/docblock`). `@doc.param` on a parameter's name token says
its callable's documentation may type it (`@doc.param.places` for a
variadic, whose places it types), and `@doc.var` that a member's own may;
`@doc.written`, in a match with the comment, is the name token the statement
under it writes; a
callable's return is typed by its own. A class's comment declares members of
it (php's `@method` and `@property`): real symbols in the class's scope whose
name tokens stand in the comment, which is why membership reads the scope and
not the place; one the class also writes in code is the code's. Every documentation comment carries
`@doc`, whether or not it documents a declaration, and is read where it
stands: each class it names is a reference there, and each parameter one in
its callable's scope, so a jump, a search and a rename take the comment with
the code. A comment is a grammar extra no other capture lands on.

A variable read splits the same way. `@expr.read.var` is the node whose
value the read is; `@expr.read.var.name`, when the node also writes a sigil
(php's `$x`), is the token that is the reference, the name the read
resolves by, and the span a rename rewrites.

`@def.pair` sits on a name token one match declares as two defs (php's
promoted constructor parameter, a property and a local). It is opt-in on
the pattern because two defs in one match are a pair only when the
document says so; the extractor links them as `Symbol::declared_with`.

`@ref.constant` sits on a free constant's spelled name (php's `LIMIT`,
`\Lib\LIMIT`), the twin of `@ref.call` in the constant table; which bare
names are values and not calls, labels or class names is the document's,
by the node they sit in. `@mark.constant` marks a def as one, and
`@def.global` beside a def says its name is the global namespace's
wherever it is written (php's `define('X', 1)`).

`@receiver.<kind>` sits on a receiver token whose value is a class, so a
call on it dispatches there: the token's `Expr` witness is the one store
of that class, and the call's lookup reads it like any receiver's value.
`class` names the class it spells (php's `Foo::m()`, through the use-map);
`enclosing` names the class of the method the token is written in (php's
`self::`, cpp's `this`), from the one method-class table; `called` is
late-bound (php's `$this`, `static::`, `new static`): the class the call
running the method is made on, that method's class where no call says. Its
value is `ReturnExpr::ReceiverOr(class)`, the shape Perl's `$self` and a
receiver `bless` take, so the call's receiver substitutes at every call
site. Which tokens these are is the document's: the extractor holds no
receiver spelling. Bare `@receiver` is the declared receiver, a parameter
(python's `self`). `@member.forward` beside a call's `@member.recv` says
the call runs on the calling method's own receiver, the token naming only
the class its lookup starts at (php's `self::m()` and `parent::m()`, which
forward the called class).

`@ref.receiver` beside a `@receiver.<kind>` says the token refers to the
object the method runs on (php's `$this`, cpp's `this`), not only to a
class: it mints a read bound to that method (`RefBinding::Receiver`), and
the token's value and member place are that object's. Which object a body
runs on is one per-scope fact (`Scope::runs_on`, minted once by the
extractor): the nearest enclosing method's, a closure inside one included,
and none inside a class-level (`@mark.static`) method. Every site that
refers to the object reads it — the token's ref, value and place, and a
bare instance member in a body that elides its receiver — so in a static
method they all come up empty. The sites that name the class (`self::`,
`static::`, `parent::`, a bare static member or static sibling call) read
the method's class and still answer there. An out-of-line cpp definition
(`int W::make() { … }`) carries no `static`, which is on the in-class
declaration only, so its body still runs on an object
(`TODO(cpp-out-of-line-static)`).

`@rettype` is a callable's declared return, captured in the def's match.
What the text says is the pack's `annot_type` to read, once for every
written type (a return, a parameter's or property's `@type.annot`, a tested
type): a `WrittenType`, whose arms may name a class by where it is written
(php's `self`, `static`, `parent`) and wait for the site to answer.
`@type.nullable` marks a type null is a value of beside what it spells, the
type of a parameter whose default is null, which php reads as `?T`: a
pattern of its own, joined to the writing site's capture by span.
`@parent.super` is a `@parent` edge the document
marks as the one its parent keyword names (php's `extends`, not an
`implements` or a trait `use`). `@parent.mixin` is one whose members stand in
place of what the class inherits (php's trait `use`): it is looked in before
every base, wherever it is written.

`@def.<kind>.of` is the member a def only gives another name to (php's `m` in
`use T { m as go; }`), and `@def.<kind>.of.class` the class it is named on;
with no class it is a mixin's of the class the def is in. The def is a member
of its own, with its own name to find and rename. What a call of it runs is
the other member: its value and how it ends are edges to that one's, and
`FileAnalysis::method_run_by` leads a jump, a hover and the parameters there.
`@receiver.mixins` marks a node whose value is one of the enclosing class's
mixins, for a member named with no class.

`@expr.wrapper` sits on a node whose value is its one content's
(`@expr.wrapper.inner`, parentheses in every pack): its `Expr` is an edge
to the content's, so a source or a receiver written in parentheses reads
what it wraps. An assignment used as a value is one too: its content is the
value assigned (php, python, R), or in C++ what it wrote to. As a statement
of its own it is read by nothing and mints no edge. A value merely inside a source (an argument, an operand) is
never the source's.

`@expr.choice` sits on a node whose value is one of several others'
(`c ? a : b`, `a ?? b`, php's `match`). Each match of it carries one part:
`@expr.choice.arm` gives its own value, `@expr.choice.set` its own where it
holds one (the left of `a ?? b`), `@expr.choice.floor` its own where the
`set` part holds none. The parts are the arms Perl's ternary and `//` mint
(`BranchArm`), folded by the same reducer. `@expr.throw` is an expression
that throws, so an arm that is one gives nothing.

## Decision: a target that takes a value apart hands out slots

`@flow.unpack` sits on a target that takes the value flowing into it apart
(`[$a, $b] = f()`, `for k, v in pairs`): its own `Expr` is that value,
wherever it comes from (`@flow.source`, `@flow.element`, …). Each target in
it matches with it as `@flow.slots` and holds one slot of the value: by its
place, which is how many `@flow.slot_next` separators stand before it, so a
skipped position counts; by that place as a key of the value, where the
target is `@flow.unpack_keys` (php's `[$a, $b] = $x` reads `$x[0]` and
`$x[1]`, whatever order `$x` was filled in); by its key (`@flow.slot`, the key read
as a subscript's `@drill.*` is); or, for
`*rest` (`@flow.slot_rest`), a list of any of the values. A target nested in
another is `@flow.unpack` in turn and takes its slot apart. Every write in it
lands where the outermost one does, so `[$a, $b] = [$b, $a]` swaps. The slot
is an expression at the target's start, so a name, a property and an element
(`@flow.place`) store it as they store any right side.

## Decision: a function-scoped variable is declared by its first write

A language whose variables belong to their function rather than a block
(php, python, R) has no declaration syntax: `$x = …` declares `$x` when no
declaration the write reaches is in force, and is a write of that
declaration otherwise. The document says so per pattern: `@def.assigned`
marks such a write. After dedup, `defs::unify_assigned` walks those defs
in source order; the first one per name that reaches nothing is the
declaration, re-anchored where its write chain ends (the callable around
it, or the file, or past it through a by-reference capture), and is visible from the top of that body, so a read above it in
a loop reaches it. Every other one becomes a `var_writes` row, minted as a
`Variable` ref with `AccessKind::Write`. The declaration carries
`SymbolFlags::SCOPE_WIDE`. One rule, the model's `variable_use`
(`model/file_analysis/dispatch.rs`, with `latest_in_force` per scope),
answers the unification, the writes and the reads for every language: each
binder mints its refs from it and `FileAnalysis::variable_binding` /
`resolve_variable` answer by name from it, over the declarations
`Symbol::variable_decl` states. It walks two chains of the model's: a read
looks along `variable_lookup_chain`, which a closed
body ends unless it captures the name; a write along `write_lookup_chain`,
which any callable ends unless it captures the name by reference,
because assigning a name a python or R closure reads from around it makes
a local. The
model's type queries take the read chain too, so a closed body answers no
type for a variable around it.

`@scope.sub.closed` is a callable body that sees no variable of the code
around it (php's functions, methods and closures; an arrow function is a
plain `@scope.sub` and sees the enclosing function's): `Scope::closed`.
`@closure.capture` is a name the callable around it takes from the code
around it by value (`use ($x)`), on `Scope::captures`: the read chain
continues past the closed body for that name alone, and a write to it binds
a local. `@closure.capture.ref` takes it by reference (`use (&$x)`,
python's `nonlocal x`): both chains continue past the body, so the body's
writes are the variable's. `@closure.capture.global` takes it by
reference from the module (`global`): both chains go on past every
callable to the file's top level. The capture belongs to the nearest
callable around the statement that states it (`docs/adr/cfg-tier.md`
§Later-running bodies).

`@flow.place` is the left side of an assignment. When its own read
projects a member (`$o->p`, `self.p`), that member takes the value and its
token is written, not read.

`@ctl.branch` and `@ctl.loop` are a construct whose parts do not all run
whenever it does, and its other `@ctl.*` captures are those parts:
`@ctl.cond` the condition, `@ctl.then` / `@ctl.else` what runs where it
holds / fails, `@ctl.then.rest` that all past the condition does (a `case`),
`@ctl.else.unset` what runs where its value is unset (`A // B`:
an `A` set and false skips `B` and still fails the test around),
`@ctl.else.throws` that nothing written does, as the construct throws there
(`assert`),
`@ctl.loop.body` what a loop repeats, `@ctl.loop.step` what
runs after each pass (a `continue` block, a C-style `for`'s iterator).
`@ctl.loop.once` replaces `@ctl.loop` when the body runs before the first
test (`do … while`). Every arm pattern carries its construct, so a
construct several patterns describe is one construct. A condition, a loop
list and an initialiser run whenever the construct does and are no arm.

`@ctl.leave.<kind>` is a statement that leaves its block unconditionally,
by what it leaves to: `return`, `throw` (to the nearest handler), `exit`
(out of the process), `break` (past the loop), `continue` (to the
loop's next test) or `jump` (to a label or another callable: `goto`).
Nothing after it in the block runs. `@flow.block` marks a statement whose
statements run in sequence where it stands (a bare block). Those are the
document's statements about control leaving; which arms of a
condition fall through, and what the rest of a block after them is known
under, the narrowing family derives by containment over the `@ctl.*`
positions (`flow-narrowing.md`, `cfg-tier.md`).

## Decision: a member operator states what it reaches

`@member.op` sits on the operator token of a member access's match.
`@member.op.<which>` names the model's `MemberOp` on it, and `@space.<name>`
on it names a namespace a member written after the operator lives in
(php's `->`: methods and properties; `::`: methods, constants and static
properties). On a member's name token `@space.<name>` is the namespaces the
access searches; on its operator it is the namespaces the operator reaches,
which is what completion offers there (`cursor-context-completion.md`).
Extraction reads neither off the operator. The cursor reads both, with the
access's receiver and name, off the same document run over its sentinel
reparse (`CursorDocument`), so no node kind says which node is a member.

A namespace capture may carry a mark, `@space.<name>.<mark>` (`SpaceMark`).
On a name token, `.illegal` is a namespace the site reaches only wrongly
(`member-kinds.md`). On an operator, `.forward` says the operator reaches an
instance member of the namespace only on the object the site already runs
on: from an instance method of the receiver's class or a class it extends
(php's `parent::m()`), elsewhere only a static member. `.spelled` says a
member of the namespace is written after the operator as it is declared
(php's `Foo::$x`), so completion lists every member of the namespace,
methods included, by its declared spelling (`Symbol::offered_as`).
`@member.spelled` is the member's token as written where that is more than
its name (php's `$x`): what a completion at the site replaces, so a typed
`$` is replaced, never doubled, and the site reaches only the `.spelled`
namespaces.

A mark is checked where it sits when the query compiles
(`vocab::check_space_marks`, over `query_predicates::capture_sites`), the
way a `#set!` key is (`SettingKey`): `.illegal` is said of a name, so it
sits on a node; `.forward` and `.spelled` are said of an operator, so they
sit on a token the document spells (`SpaceMark::sits_on`). Where a capture
sits is read off the pattern as written, never off a list of node kinds;
a misplaced mark is a document error, not a silent no-op.

## Decision: a def with no name is named from its anchor

`@def.<kind>.anchor` is the token that opens a def written without a name
(php's `class` in `new class {…}`). The pack's `default_name(kind, at)`
names it from the anchor's position, so two anonymous classes in a file
are two classes (`class@anonymous:20:18`), and the def carries the
`anonymous` attribute. The match's `@context.*` and `@parent` read that
name, so its members file under it and its parents edge from it.
`@receiver.declared` on the same token makes the token's value that class.
A structure-only default (`(anon)`, `(union)`) ignores the position.

## Decision: a kind's meaning lives on the kind

What a kind means is a method on its enum, matched exhaustively:
`DefCap::sym_kind` (the `SymKind` it projects to), `DefCap::marker`
(the `union` / `reexport` / `macro` attribute and the `SymbolFlags` it
implies), `MarkCap::flag` (the `SymbolFlags` a `@mark.<flag>` states about
the declaration whose name token it captures), `LitKind::value_type`,
`ObsKind::observation`. A new kind does not compile until it says what it
is.

## Decision: each capture family has one handler file

`query_extract/extract/` holds the driver (`mod.rs`: the event flatten,
the sort, the shared `ExtractState`) and one file per family: `scopes`,
`defs`, `refs`, `members`, `flow`, `narrowing`, `commands`, `imports`,
plus `links`, which the driver reads while flattening (below).
`family(Capture)` is an exhaustive match, so a new variant does not
compile until it names its family. A family file may expose up to three
entry points, each run by the driver at a fixed point:

- a flatten hook, for a capture that needs its live node (a declarator to
  peel, a receiver to unwrap). What it reads that the text cannot carry
  rides on the event as a `Payload`;
- `handle`, called once per event in source order, with the scope stack
  and the ancestor stack in force;
- post-passes, which the driver lists in the order their rows and
  witnesses land. That order is load-bearing: the witness bag is
  latest-wins for some reducers, and a flow join reads the symbol table
  only after def dedup and the command defs.

## Decision: the extractor joins on the syntax tree, not on tables

Every capture is a fact on its node in the core syntax tree
(`docs/adr/core-syntax-tree.md`): a `NodeFacts` entry on the node's site,
the head of the same-range chain it sits in, so the tags other patterns put
on one node are that site's facts (`on`). A node's subtree is an id
interval, so the captures inside it are one slice (`within`, and
`list_items`, which skips a nested list of the same tag by its subtree
end); the captures holding it are on its enclosing sites (`around`). The
walk visits sites in preorder, a site's captures by tie rank then match
order. Beside the tree sits only match → captures, because a match spans
nodes: every capture a pattern made is one lookup from any other
(`in_match`). The walk records what it minted on each capture (`Minted`: a
declaring name, a class's identity, a member read's projection, the row a
def's written return settles), so a capture of any match asks the node it
names.

A handler therefore keeps no join table. The state a family keeps is only
what the walk alone knows when it reaches an event: the scope a target
binds in, a context waiting for its body's scope, a narrowing waiting for
the flow edges. A new cross-pattern fact is a field on `Minted` or a
`Payload`, never a map keyed by match id or span.

A feature that teaches the extractor a capture touches the variant, the
family routing line, and the family file it lives in. When a language
needs extraction a query cannot express, its frontend adds a typed Rust
handler in the same shape rather than a string-keyed hook on the pack.

## Decision: a scope capture says what the scope does

A scope's name-lookup rule is the document's to state, never something a
consumer reads off the shape of the scope or the language serving it.
Python's class body is in force for the code written directly in it and
not for a method of the class or a class nested in it; PHP's function
body sees no variable of the scopes around it but the ones it captures.
Both are rules ABOUT a scope, so each is a `ScopeCap` spelling the
document opts into (`@scope.direct`), minted as a field on the model's
`Scope` (`Scope::direct`) — rule #11, at the producer — and read by ONE
walk, `lookup_chain`, which every name lookup takes: a variable read, a
bare class spelling. A pack that says nothing keeps the plain lexical
chain.

The walk is a type, so a lookup cannot route around it. `lookup_chain`
returns a `LookupChain`, and that value is the only way to list the
names a scope binds for lookup (`LookupChain::bindings`, which also
drops a member declared through a receiver). The containment climb,
`scope_chain_of` — what a scope is inside: its class, its callable, its
package — returns bare ids and lists no names; what a scope DECLARES,
for the outline and a class's members, is `SymbolTable::
declared_directly_in`, named so no one reads it as a lookup. Every raw
climb up `Scope::parent` outside the walkers is allowlisted with its
containment reason (`layering_tests::raw_scope_climbs_are_containment_only`,
count-exact, shrink-only): a new one fails `cargo test` until it moves
onto the lookup chain or says why it is containment. In-scope
completion, `visible_symbols`, the receiver a `self.x` write joins, and
Perl's binders (`resolve_variable_refs`, the hash-key owner fallback,
`visible_variable_decl`, gated parameter types) walk it; Perl marks no
scope `direct`, so its answers are unchanged.

Lookup is not ownership. Whose member a declaration is comes from the
scope a class's own match opened (`@context.class` with its `@scope`),
and stops at a callable whatever the document marks; how a name resolves
comes from `lookup_chain`. The two share one fact, the callable boundary
(`callable_reach`: a site's scope out to the nearest callable). A
declaration joins the class whose body is on its reach, and a direct
scope is in force for a use only as the innermost direct scope on its
reach. Neither is a namespace section: the lane holds namespaces only.

Where code runs is a scope fact too. A def's header — Python's base
list, parameter annotations and defaults, `-> T` — is evaluated in the
scope the def is written in, though the def's own `@scope` covers it.
The document marks each header region `@scope.header`, and the extractor
mints it as a scope whose parent is the def's declaring scope: a use
written there, and a lookup at any point in it, starts outside the def
by the ordinary walk, with no consumer comparing a position against a
body. A name the header DECLARES (a parameter) still binds in the def's
own scope (`ExtractState::bind_scope`). One fact for every header
expression, not an arm per construct: the base list is one more region.

The spelling names the behaviour, not the construct: `direct` is a scope
whose names are in force only for code written directly in it, whatever
the language calls that scope. A generic capture may never carry one
language's rule — `@scope.sub` once minted a Python-only section kind,
which is why the rule moved here.

## Decision: a member is declared where the document says, once

Python's document captures two member shapes, and each reuses a model
the rest of the server already reads.

A name a class body binds (`count = 0`, `a: int`, `b: int = 5`) is two
names from one token: the class's data member (`@def.field`,
`Counter.count`) and a name in the class scope (`@def.var`), which code
written directly in the body reads bare through `lookup_chain`. The match
says so with `@def.pair`: the two defs carrying one match id are linked
each way as `Symbol::declared_with`, the relation Perl's `has` already
mints. The twin is no class content of its own. The pair is a field group
(`field-projections.md`): the member is its reader, read rather than
called, and the twin's uses are its variable spellings, so a rename from
either spelling, in any file, rewrites both. A
binding with a value is `@mark.static`; a bare annotation declares an
instance's attribute and stays unmarked.

A write through a receiver (`self.n = …`, `@def.slot`, receiver token
`@def.slot.receiver`) declares an instance slot: a `HashKeyDef` owned by
`HashKeyOwner::Class`, Perl's own model for `$self->{n}`. The owner is the
class the receiver is TYPED as at the write — the receiver parameter's
class, an annotated parameter's or local's annotation, a local's value
(`o = Counter()`) — asked of the assembled analysis's own registry
(`skeleton::declare_slots`, the last step of `into_file_analysis`, the
slots adopted into the sealed baseline). A write declares only when
neither its class nor an ancestor already declares the name (a class-body
binding, a member, an earlier slot); every other write, augmented or not,
and any write through an untyped receiver, stays a member reference. The
write's own token stays a member reference too.

What a write puts in a member is a separate fact, and not a slot's: an
assignment writes the place its left side denotes. `@flow.place` marks
the left side, whatever it is, beside `@flow.source`; the vocabulary has
no lvalue kinds. The place is what the left side's own read projects, so
a write lands where a read of the same expression looks, at any depth
(`self.a.b.c = v` writes `c` of the class `self.a.b` is). A name's place
is its binding, which `@flow.target` writes and rebinds; a left side no
read projects (a subscript, until element reads are minted; a tuple,
until destructuring pairs its elements) takes nothing. The member token
of a place a member read projects is a `Write` ref, whether or not a value
flows in (the token rides `MemberRead`, the written place is one of
`place_writes`, the same writes that end a move or a narrowing): C++
marks every assignment's left side a place and gives only `=` its
`@flow.source`, so `q->n += 1` writes `n` and states no value, and a
reset call's member receiver (`o.v.clear()`) is a write too. A
member read's place is the member of the class the receiver's value is
(`skeleton::settle_member_writes`, after the slots, adopted into the
sealed baseline with `FileAnalysis::adopt_witnesses`). A
member the file declares on that class or an ancestor takes the write
into its declaration's `Variable`, as a variable takes one, so a declared
type outranks what flows in. Any other member — an instance slot, or one
declared in another file — takes it on `Member{owner, name}`, the
attachment a C++ or php member declaration's value rides and a member
read's `ValueHop` chases, where each write is an arm and the arms agree
as a hash slot's writes do: two classes are no answer. The witness spans
the class body, as a declaration's does, so a method above `__init__`
reads what `__init__` writes.
`TODO(member-write-declared-elsewhere)`: a write to a member declared in
another file lands on the writer's `Member` and shadows the declared type
until the declaration is decided with the index.

`TODO(slot-owner-deferred)`: an owner only the index can name (a receiver
typed by another file, a parent declared in another file) is still decided
without it. The target is Perl's shape — the write is a ref whose owner is
a late binding (`key_owner`, which reads the lexical's type with the
index), and
"declared" is the first write whose decided owner is the class — landing
with the php variables stack (`unify_assigned`, `TODO(assigned-unify)`).

A slot is reached only through a receiver: it is no bare name anywhere,
because the lexical walk binds Variables alone. Member lookup reads it
first — `NameSpellings::instance_slots` is the language's data saying its
instance slots shadow the class's members (`BeforeClass`), so
`resolve_member_in_ancestors` walks the ancestry for a class-owned slot
before it walks it for members, and `slot_class_of` makes a slot class
content for goto-def, references, rename, hover and completion. Perl
keeps its keys apart from its methods (`Apart`), so nothing changes there.

A receiver parameter holds an instance of its method's class. The
extractor states that as the parameter's value at its binding site, so a
member written or read through `self` dispatches on the class.

## Decision: a fact the grammar parses is a capture, not a text probe

When the grammar already gives a fact its own node, the document captures
that node and the driver reads the capture; it never re-derives the fact
from the text of a wider capture. Python parses `from ..x import C` as
`relative_import(import_prefix "..", dotted_name "x")`, so the dots are
`@import.relative` and the module is `@import.prefix`, joined to each
`@import.name` by match. Whether an import is relative is whether the
capture fired, and its level is the number of separators the capture
holds. What a level climbs from is the language's `ImportPrefix` rule
(`PackageRelative` for Python); a language without relative imports
(PHP's `use \A\B\{C}`) never captures one.

## Decision: depth is chained from links, never walked

A tree-sitter pattern has a fixed depth: no descendant axis, no recursion,
and quantifiers repeat siblings, never nesting. Some structure nests
without bound, such as a declarator wrapped any number of times
(`Foo**& f()`) or a name qualified any number of times (`A::B::m`). One
pattern per depth would silently miss the next depth.

So the document states each level once, as a link: `@link.from.<walk>` on
a node and `@link.<rel>` on the node one level away, by a closed set of
relations (`inner`, `declares`, `scope`, `name`, `base`, `outer`). The `<walk>` suffix
names the walk the link belongs to, from a closed set (`ool`, `qualifier`,
`deref`, `spelled`, `gate`), and each walk has a root capture (`@ool.def`,
`@qualifier`, `@nested.target`, `@ref.spelled`, `@ctl.gate`). The `gate` walk
is the one that climbs: from a call out through each node that runs it
whenever it runs (`outer`: the statement around an expression, an
assignment storing a value, parens), to the statement control passes
through, so `a = (b = f())` gates at any depth. The `spelled` walk carries
a reference its match names by the whole spelling from the node the
document tagged down to the token it rewrites (`f` in `a::b::f<T>`), and
mints the scopes it passes as the reference's qualifier, so no consumer
splits the spelling to recover them. The `deref` walk also reads `@deref.*` marks, which say
what a level is rather than where it leads (`docs/adr/pointer-stack.md`). The driver
records every link while it flattens the matches, keyed by walk and node id.
A walk starts at its root's node and follows only its own links
(`extract/links.rs`), so two walks never read each other's edges, and a
reader of the document sees which construct each link serves. Rust reads no
node kind and no field to do it; which node links to which is the
document's statement. The compile fails on a pattern with a link but no
single `@link.from.<walk>`, a `from` with no link, or a walk whose root
capture the document never uses.

## Consequences

- A new capture starts as a new variant. The vocabulary change is an enum
  diff, reviewable apart from the handler that reads it.
- Links are read before any other capture, because a level inside a
  definition is matched after the definition. The driver keeps the whole
  file's captures until every match is in, then flattens them.
- A variant can have no reader. `@flow.assign` names a pattern's root so
  the document can anchor `@flow.target` and `@flow.source` under it; the
  driver reads the two halves, not the anchor.
- The enum covers the pack skeleton documents and Perl's `perl/flow.scm`,
  whose minter (`builder/narrowing.rs`) reads the same `@flow` variants and
  refuses, at compile, any capture it does not read. `@flow.clear` (a bind
  that resets the name, no value in) is Perl's today; a pack document may
  name it, and no pack reader acts on it yet. The rhai plugin patterns
  (`pattern_dispatch.rs`) and cpp's internal reparse queries name their own
  captures, read by their own code.
- The capture table lives as long as its compiled query: one per pack,
  leaked to `&'static` for the life of the process.
