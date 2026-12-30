# ADR: Symbol flags are a closed set every language maps onto

A symbol's declaration facts — static, abstract, non-public, extern, a
generated reader — are a `bitflags!` set, `SymbolFlags`, and consumers
ask `contains(..)`. No consumer compares an attribute string.

## One vocabulary, one table

`TryFrom<&str> for SymbolFlags` is the canonical spelling → flag table.
A pack's skeleton conversion feeds it the attribute tokens its queries
captured; a spelling the table does not know is display text (cpp's
`register`, a php `#[Attr]` name) and mints nothing. Perl feeds it
through its own spelling table, `conventions::field_attribute_flag`
(`:param` → `PARAM`, `:reader` → `READER`, the `:writer` / `:mutator` /
`:accessor` family → `WRITER`), because Perl's spellings differ from the
canonical names while the facts do not: a Corinna `:reader` and a Moo
`is => 'ro'` both say "this slot has a generated reader". Perl is a
declarer like any pack; nothing about the flag set knows which language
minted it.

A flag that states a structural role rather than a declared attribute is
minted from a capture, with no spelling in the table: `RECEIVER` is the
symbol a document's `@receiver` names when the receiver is declared
(python's leading `self` / `cls`), so the outline and the class-member lane ask the symbol instead
of comparing its name against a per-language list. `CONSTRUCTOR`,
`CONTRACT` and `DYNAMIC_MEMBERS` are the same kind of fact, stated by a
`@mark.<flag>` on the declaration's name token: php's document marks
`__construct`, every method declared without a body, and a class whose
body declares a catch-all. Perl mints the first two where it mints the
symbol, from its `new` convention and from a role's `requires`. A Perl
named sub's first parameter is a guessed receiver
(`Invocant::Guessed`): it carries no flag, and readers ask
`FileAnalysis::is_receiver`, which reads the flag or the guess.
`SCOPE_WIDE` is the kind of def that minted it: a variable `@def.assigned`
declares is in force across its scope, so the binding rule
(`variable_use`) reads it off the symbol.

`BODILESS` is Perl's `sub NAME;` / `method NAME;`, minted where the walker
sees no body: all the Perl text an XS or AUTOLOADed sub has. Whether a
definition exists elsewhere is resolution's to answer, so the rule (a
definition in any file beats a declaration in any file, and a declaration
answers only for a name nothing defines) lives on the lookups:

- **In a file**, `SymbolTable::settle_declarations` ranks it with the
  declarations that hold a name only where nothing else does
  (`InstalledAt::Never`), so any definition of the name replaces it. The
  builder mints it past every pass that asks what the file defines
  (`mint_forward_declarations`), so a call beside `sub NAME;` is still asked
  of the file that has the body.
- **Across files**, the index files it in a relation of its own
  (`CrossFileLookup::bodiless_files`): `declaring_files` stays the files that
  define a name, which is what types a call and says whether it comes back.
  `declared_in_package` / `declaration_of` and the method walk
  (`member_resolution_on_class_pass`) answer with a declaration only when no
  file defines the name.
- **Listings** read `listed_symbols()` (outline, both completion lanes, the
  heatmap, workspace/symbol's resident sweep), and workspace/symbol runs
  `prefer_definitions` over the gathered hits.
- **Goto-def from the declaration itself** goes through the CandidateSet's
  decl→def step (`preferred_definitions`), whose Perl arm lands on the
  definition a call lands on, the declaration kept second.

cpp's bodiless prototypes do not mint `BODILESS`: that step's pack arm asks
whether a callable has a body scope.

A `@mark` also states a declared attribute whose modifiers come in any
order, which one def pattern cannot list (php's `private` / `protected`
beside `static`, `readonly`, `abstract`). A
mark joins its symbol by the name token's span, since it is a pattern of
its own; a mark spelled like an attribute mints that attribute's flag
(`vocab_tests`).

## Access scope

`PRIVATE` and `PROTECTED` say where a member may be named from, and
`SymbolFlags::access_scope` reads them as an `AccessScope`: `Class` (its
declaring class alone), `Family` (that class and its descendants, and its
ancestors too where the language's `FamilyReach` is `Lineage`: php's) or
`Anywhere`. `set_scope` answers the same enum for where a slot may be
written from (php's `private(set)` / `protected(set)`). php states the
flags in its document (`@mark.private`, `@mark.protected`); cpp's
access-label scan stamps them, since a label governs the siblings after
it. A gate asks a `NamingSite` — the class the code is written in and
its lineage, walked once by the MRO walk — whether it may name a member
of a given class, and the write rule asks it under the member's set
scope, so naming and writing share one family test. The reach is a
convention (`LanguageConventions::family_reach`), read by language id.

Perl's lexical subs and methods (`my sub`, `my method`) are not on this
axis. They are names bound in a block from the declaration down, and
`$obj->name` never reaches a lexical method even inside its block, so a
`Block` scope on the same enum would admit a member access that does not
dispatch. A Corinna `field` is a lexical of its class body, never named
through `->`, and its `FieldGroup::private` is about storage identity
(a subclass's same-named field is another slot), which rename widening
reads, not visibility.

## Why closed

Every flag added so far has turned out to have a language-generic
meaning, which is exactly what lets a consumer ask the flag instead of
the string. The set also rides the cache blob as a bare `u32` (an
explicit serde form, so a flag added at the tail reads old blobs
unchanged), so a frontend-private bit would need a stable allocation per
frontend or blobs would misread across packs.

## The open-set fork

If a frontend ever needs a flag core never reads, the seam is this table:
a pack would declare an attribute-to-flag table of its own over a
pack-reserved bit range, owning both the mint and the only reader, and
the core would carry the bits opaquely. That is a table entry, not a new
mechanism, and it is not built until a consumer exists.

## Validation

An unknown spelling is an error at the producer (`UnknownAttribute`),
never a silent `continue`. Query-declared attribute spellings are
validated when the overlay compiles; source-token attributes are checked
at mint.
