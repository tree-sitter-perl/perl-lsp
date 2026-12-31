# Class names in strings: core slots and plugin-declared parameters

Status: Part 2 is `class_names()` (`docs/adr/plugin-system.md`), agreed on
in #1102, with two of its columns left out until something needs them: `keys`
(a class under a named option, `has x => (isa => 'Foo')`) and `prefix` (a
class written relative to a base). Of Part 1, the tests of a class (`isa`,
`DOES`, `ref($x) eq 'Foo'`) are references; `bless`, a string invocant and
`@ISA` are not. What follows is the proposal as it was written. Follows
#749 (closed): a string becomes a package reference because of where it
is used, never because it looks like a package name. Rule #16 applies
throughout: the build records where a string sits, and whether it names a
class is asked at query time.

## Where we are

A string is a `PackageRef` today only as a parent: `use parent` / `use
base`, Moose/Moo `extends` / `with`, and Mojo::Base's parent. On `main`
(`b5590398f`), `--references` on `package Foo` in

```perl
package Foo; sub new {1}
package Bar; our @ISA = ('Foo'); push @ISA, 'Foo';
my $o = 'Foo'->new; bless {}, 'Foo'; $o->isa('Foo'); ref($o) eq 'Foo';
```

lists the declaration only. Go-to-definition, hover and rename all
behave the same: none of these strings counts as `Foo`.

## Part 1: core slots

Perl's own semantics, so core owns them. In scope:

| slot | example | the string is |
|---|---|---|
| `bless`'s second argument | `bless {}, 'Foo'` | the class the reference is blessed into |
| a string invocant | `'Foo'->new`, `"Foo"->new` | the class the method is looked up in |
| `isa` / `DOES` on any receiver | `$o->isa('Foo')`, `Foo->DOES('Role')` | a class or role (`UNIVERSAL`) |
| `UNIVERSAL::isa` / `UNIVERSAL::DOES` called as functions | `UNIVERSAL::isa($o, 'Foo')` | the same, second argument |
| a write to `@ISA` | `our @ISA = ('Foo')`, `qw(Foo)`, `push @ISA, 'Foo'` | a parent, like `use parent` |

Each holds a plain literal only: no interpolation, nothing through a
variable (Part 3). The `isa` row is the method `UNIVERSAL` defines. Any
receiver qualifies, so whether an `isa` override changes the meaning is
asked at query time, not at build time.

To decide:
- **`ref($x) eq 'Foo'` and `blessed($x) eq 'Foo'`.** The narrowing code
  already reads the literal as a class. Should the literal also be a
  reference to it? It names the class only when compared with `ref` or
  `blessed`; `ref($x) eq 'HASH'` names a reftype.
- **The `@ISA` row.** Writes to `@ISA` already feed `package_parents`;
  this row only adds the references. Is that in scope here, or is it a
  separate change?

Out: `->can('m')` (a method name), `require 'Foo/Bar.pm'` (a path; it is
already a document link), and hash keys and other strings that look like
a package (the #749 counter-examples).

## Part 2: plugin-declared class-name parameters

A plugin states that a parameter takes a class name. Examples: Moo and
Moose `has`'s `isa` / `does`, DBIx::Class `has_many` / `belongs_to`'s
result class, `Class::Load::load_class`, `Module::Runtime::use_module`,
Catalyst `$c->model('Name')` / `forward`. A new API v2 manifest uses the
same slot as `input_keys()` and `callback_contracts()`. The targets
below are illustrations, not checked against each framework:

```rhai
fn class_name_args() {
    [ #{ slot: #{ target: #{ Sub: #{ "package": "Class::Load", name: "load_class" } },
                  place: #{ from_start: 0 } } },
      #{ slot: #{ target: #{ Method: #{ class: "DBIx::Class::Relationship", name: "has_many" } },
                  place: #{ from_start: 1 } },
         prefix: () },
      #{ slot: #{ target: #{ Sub: #{ "package": "Moose", name: "has" } }, place: #{ names_after: 1 } },
         keys: ["isa", "does"] } ]
}
```

- `slot` means what it means in `callback_contracts()`: a `Method`
  target counts for every class that inherits the method, and a `Sub`
  target for a call the file binds to that package.
- `keys` addresses named options inside the slot (`isa => 'Foo'`). Its
  span and position rules are `input_keys()`'s.
- `prefix` covers a framework that writes classes relative to a base.
  DBIC writes `'Schema::Result::Artist'` or a short name, and Catalyst
  writes `'DB'` for `MyApp::Model::DB`. How it composes is open: a fixed
  string, the receiver's class, or the call's package. Without `prefix`
  the string is the full name.

## How the reference is minted

The build cannot know that a call is a contract's call: whether `$rs`
in `$rs->has_many` is a DBIx::Class class is a query. It records the
string and its call; the query decides. The precedent is
`RefBinding::CallArgKey` (a hash key among a call's arguments, whose
owner is read from the call at query time).

- **Core slots (Part 1):** the slot is syntax; `bless`'s second argument
  is a class wherever it is written. Mint a plain `PackageRef` at the
  string's content span, as `use parent` does.
- **Plugin slots (Part 2):**
  - For each argument written in a slot some contract names (matched by
    the call's name, as `note_callable_args` matches), mint a `PackageRef`
    at the content span. It carries a new binding, `RefBinding::ClassArg
    { call: RefIdx, place }`, appended at the end for bincode stability.
  - The ref counts as the package where the reader's index binds the
    call to the contract's target, by the same test `PassedIn` uses: a
    member call's receiver `isa` the target's class, or a free call bound
    to the target's package.
  - `refs_to`, `find_definition` and rename read it through one accessor,
    so no consumer matches the binding itself.
- **Rename:** both kinds are literal sites and are rewritten. A `prefix`
  site rewrites only the part it spells, or rename refuses it, like
  `SiteRewrite::Construction`. Which of the two to do is open.
- **Cost:** one pass over the calls a contract names. That pass already
  runs for `callback_contracts()`; nothing else surveys the whole tree.
  No dedup over all refs (the #749 quadratic).

## Part 3, later: strings through variables

`my $class = 'Foo'; $class->new`, or a string that reaches a slot through
a sub's return. That needs the value lane to carry string literals to the
slot that reads them. Out of scope here. Part 1 and Part 2 sites are
where Part 3 would attach.

## Acceptance

- The probe above lists all five string sites in `--references` (four
  if `ref eq` stays out) and renames them with the package.
- The #749 counter-examples stay plain strings: `$h{'Foo::Bar'}` and
  `('Foo::Bar' => 1)` as a hash key, `\&{'Foo::bar'}`, `->can('Foo::baz')`.
- With a manifest row for Moose `has`, the IntelliJ Perl plugin's
  (Camelcade) `mooseAttrs` resolve fixture gets its six `isa` / `does`
  strings (`scripts/camelcade/`, #753).
- No change to the cost of a file without contract calls. A file with
  them pays one walk over its call nodes, already done for callback
  contracts.

## Open questions

1. Is `ref`/`blessed eq` in Part 1?
2. Does the manifest get its own name (`class_name_args`), or does it
   become a `takes: "class"` kind on a general argument manifest?
3. How does `prefix` compose (fixed text, receiver class, call package),
   and how does rename treat a prefixed site?
4. Should a ref whose class no file declares show a diagnostic
   (`load_class('Typo')`), or stay silent like an unknown class invocant
   today?
