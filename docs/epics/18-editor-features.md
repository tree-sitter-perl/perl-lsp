# Epic 18 — Editor features

**Size:** L, in independent phases. **Depends on:** nothing to start. Phase D
adds rows to the check registry Epic 7 owns; Phase E's "extract sub" reads the
flow facts of Epic 16.

## Mission

Turn what the engine already knows into things a person does in the editor.
A comparison with PHPantom (a PHP server; 2026-12-24, repeated 2026-12-27)
showed most of its lead is not in types: it adds imports, helps with
arguments, writes missing methods, moves code. The same features were then
tried in Perl, and most are missing there too. So each one is built once, for
every language, on facts the model holds.

## Where each language stands

Tried over LSP on 0.11.0, 2026-12-29, with small files. PHPantom's
column is the 2026-12-27 rerun. "One build" says whether the same code can
serve every language once the language states its own spellings.

| Feature | Perl | PHP, Python | PHPantom | One build | Phase |
|---|---|---|---|---|---|
| Completing a class name adds its import | no | no | yes | yes | A |
| Fix: import this class | no | no | yes | yes | A |
| Import on completing a function | yes | no | yes | yes | A |
| Signature help for methods, constructors, functions | yes | no | yes | yes | B |
| … for built-ins | no | no | yes | yes | B |
| … for calls without parentheses | no | n/a | n/a | Perl only | B |
| Say when there are too many arguments | no | no | – | yes | B |
| Complete a method to override | no | no | yes | yes | C |
| Fix: write the methods a role or interface requires | no | no | yes | yes | C |
| Fix: declare an undeclared variable | no | n/a | n/a | Perl only | C |
| Report a syntax error | no | no | yes | yes | D |
| Wrong number of arguments | no | no | too few | yes | D |
| Unknown class or module | no | no | yes | yes | D |
| Call to a private method | no | no | yes | yes | D |
| Call to something deprecated | no | no | yes | yes | D |
| Code after a `return` | no | no | yes | yes | D |
| Extract variable, extract function | no | no | yes | yes | E |
| Generate a constructor | no | no | yes | yes | E |
| Inline variable | no | no | not checked | yes | E |
| Reference counts above each sub (code lens) | no | no | yes | yes | F |
| Keyword completion | no | no | yes | yes | F |
| Grow the selection | yes | no | yes | yes | F |
| Formatting | perltidy | no | yes | runs a tool | F |

Kept elsewhere, so not repeated here:

- Unused imports and unused variables: Epic 7 Phase E (PL003, PL004).
- Renaming a package also renames its file: Epic 6 Phase B.
- PHP's own completion slots (enum cases, `match` arms, doc comment tags) and
  its warnings that need stubs or docblock types: PHP's next round,
  `docs/ROADMAP.md`.
- `textDocument/declaration`: a non-goal in `docs/prompt-lsp-surface-parity.md`.

## Read first

- `docs/adr/cursor-slots.md` and `docs/adr/cursor-context-completion.md`: what
  kind of hole the cursor is in, for every language.
- `docs/adr/resolution-candidate-set.md`: names come from its projections.
- `docs/adr/role-contracts.md`, `docs/adr/ignore-comments.md`.
- `docs/adr/named-arguments.md`: what a sub takes.
- `docs/prompt-lsp-surface-parity.md` for Phase F.

## Current state (grep these anchors)

- `src/lsp/symbols/code_actions.rs`: quick fixes only, each answering a
  warning (import a function, guard an undef, `.` to `->`), plus the ignore
  comments. `fn code_action` in `src/lsp/backend/server.rs` passes the
  warnings on and not the selected range, which Phase E needs.
- `find_use_insertion_position`: where a new `use` line goes. Perl only.
- `IndexCore::available_names`: every module name the dependency map can
  place, for every language with a map.
- `struct DriverCaps` in `src/build/language_driver.rs`: `signature_help` and
  `selection_range` are on for Perl alone.
- `fn detect_call_slot` in `src/lsp/cursor_slot.rs`: which argument the cursor
  is in.
- `unfulfilled_role_requires`: the missing methods, already known.
- `src/model/checks.rs`: a new warning is a row here first.
- `src/lsp/symbols/completion.rs`: function completion sends its import as an
  extra edit.

## Phase breakdown

### Phase A — a name brings its import

```perl
my $cart = Shop::Legacy->new;     # accepting "Shop::Legacy" adds nothing today
```

1. Accepting a class name whose module the file does not load adds the line
   that loads it. The line and its place are the language's to state:
   `use Shop::Legacy;`, `use App\Models\Cart;`, `from shop.cart import Cart`.
   `find_use_insertion_position` moves behind that and keeps one copy.
2. The last part of a name finds the class: `Lega` offers `Shop::Legacy`. In
   Perl the full name is inserted; in PHP and Python the short one.
3. "Import this class" for a class already typed. It must stay silent where
   something else loads the class (a parent file, a framework loader), which
   is the visibility question `ScopedLookup` answers.

**Acceptance:** the edit and the completed line are asserted as text for Perl,
PHP and Python; a name the file already loads gets no edit; a class declared
in the same file gets no edit.

### Phase B — signature help everywhere

```perl
substr($text, |)          # nothing today
shop_total 1, |           # nothing today
shop_total(1, 2, 3|)      # shop_total takes one: no sign of it
```

1. Built-ins, from the table `src/model/builtins.rs` keys and the text
   `src/index/builtins_pod.rs` holds.
2. Calls without parentheses.
3. **Too many arguments.** Say it in the popup itself: no parameter is
   highlighted and the label says the sub takes one.
4. PHP and Python: the call slot for each grammar, the active parameter by
   place, and a named argument picking its parameter by name.

Typing the popup's label runs on the server's main thread today. Moving it off
is its own fix in 0.11.1, and comes first: (4) brings the label to larger
files.

**Acceptance:** one gold row per bullet and language, with the active
parameter asserted; an unclosed call still answers.

### Phase C — write the missing code

```perl
package Shop::Printer;
use Moo;
with 'Shop::Role';        # requires 'price': warned about, not written
```

1. "Write the missing methods" on `role-requires-unfulfilled`, and the same
   for a PHP interface or an abstract parent.
2. `sub ren|` in a subclass offers the parent's `render`, and in a class with
   a role the methods it requires. Accepting one writes the parameters too.
3. "Declare `$total` with `my`" on an undeclared variable, at the statement
   that first assigns it.

**Acceptance:** the written code parses, and the warning that offered the fix
is gone when the result is read again. The body text is asserted.

### Phase D — warnings people expect

```perl
sub area ($w, $h) { return $w * $h }
area(1, 2, 3);            # dies at run time: silent today
Shop::Nope->new;          # no such file: silent today
$cart->_secret;           # another class's private method: silent today
```

Built on checks that declare what they read, so that a new one is priced and
shares its inputs; that design comes first in 0.11.2. In order:

1. **Syntax errors.** The tree already marks them. Our parser is not perl, so
   the check waits for a corpus count of files perl accepts and we mark; it
   ships off by default until that count is near zero.
2. **Wrong number of arguments**, where the language itself enforces it: a
   Perl signature, a Python function, too few for a PHP one. A sub that
   unpacks `@_` is never warned about on count alone.
3. **Unknown class or module.** Only where the visibility rules can say no
   one loads it. Epic 3's one verdict decides; no second suppression list.
4. **Private and deprecated.** Perl states neither, so both read a convention
   (a leading underscore, a POD heading) and stay hints.
5. **Code that can't run after a `return`.** Epic 16 has the fact.

**Acceptance:** Epic 7's rule per lint: its own commit, and a count over the
real corpora before and after, read by hand.

### Phase E — move code around

```perl
print $cart->total * 1.2;            # extract: my $price = $cart->total * 1.2;
```

1. Pass the selected range to the handler.
2. Extract variable, then inline variable. Extracting asks for a value the
   language can name, so a list in Perl becomes an array.
3. Extract sub. Which variables go in and which come back is a question about
   reads and writes across the selection; without a sound answer (a `return`
   or `last` inside it, an alias) the action is not offered.
4. Generate a constructor from the attributes a class writes.

**Acceptance:** the result is asserted as text, and for Perl run: a small
program prints the same before and after.

### Phase F — the remaining editor verbs

1. **Reference counts above each sub** and **pull diagnostics**, as
   `docs/prompt-lsp-surface-parity.md` ranks and bounds them.
2. Keyword completion (`forea|`), from each language's query document.
3. Growing the selection in PHP and Python: a walk up the tree the driver
   already holds.
4. Formatting for PHP and Python runs the tool the project uses, as Perl runs
   perltidy.

## Order and releases

As planned on 2026-12-29:

| Release | Phases |
|---|---|
| 0.11.2 | A, B, and D |
| 0.12 | C |
| no release yet | E, F |

A and B are used on almost every line typed, and A to C need no new analysis.
E is the largest and the one where a wrong answer breaks code.

## Non-goals

- A second list of a language's words. An import line, a method stub and a
  keyword are stated by the language (rules #12 and #15), never spelled in a
  handler.
- An edit that is only probably right. A refactoring that can't prove what it
  needs is not offered.
- Making our own formatter.

## Invariants to preserve

- Handlers do no analysis: names come from the CandidateSet, facts from
  `FileAnalysis`, the edit's text from the language.
- Completion never waits on the resolver. An import edit for a name still
  being located is resolved when the item is picked.

## Language-pack beat

Every phase is owed to every language, and the seam is neutral except for
three things a language states: how an import line is spelled and where it
goes, how a method stub is spelled, and which words are keywords. PHP and
Python get B and part of F by filling in what Perl has. Calls without
parentheses and `my` are Perl's alone, because only Perl has them. C and C++
take B, C (virtual methods) and E; an `#include` for a name is a separate
question, since the name does not say its header.

## Scaling beat

- Class names offered at every keystroke come from `available_names`, listed
  once per map generation. Matching the last part of a name must be a lookup
  there, not a scan: FHEM's workspace plus dependencies was 33,912 files
  (`corpus/README.md`).
- A reference count per sub is a references walk per sub. At 138k files one
  takes 265 to 368 s (2026-08-17, Epic 15 Phase A), so the count is asked per
  lens as it scrolls into view, never for the whole file.
- Phase D's warnings run on every edit. Each reports its cost through the
  per-file check lanes (`bench/MEASURE.md`).

## Verification gate

The house gate in `docs/epics/README.md`, with one gold row per feature and
language, plus an e2e scene for each edit, since only an editor shows that the
extra edit and the completed text land together.

## Sizing

A, B and C are one arc each. D is one PR per warning. E is an arc for
variables and another for subs. F is separate small PRs.
