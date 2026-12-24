# ADR: Inlay type hints show only what the declaration doesn't spell

A type hint is worth a reader's attention only when it says something the
line doesn't. `FileAnalysis::type_hints` is the one selection; the LSP
adapter maps its answers to `InlayHint`s and decides nothing. It reads across
files through the index like hover does, so a hint is as good as the
other verbs' answer at the same moment.

## Variables

A variable gets no hint when any of these holds:

- **No declaration in the source.** `DeclKind::Mention` (`@_`, `$_`, `%ENV`)
  and `DeclKind::Implicit` (a first write without `strict`) are minted at
  a use, so a hint there lands mid-expression, once, wherever the first use
  happens to be. They are left out the way the outline leaves them out.
- **It is a receiver.** `FileAnalysis::is_receiver`: a stated one carries
  `SymbolFlags::RECEIVER` (a Corinna `method`'s implicit `$self`, python's
  `self`), and a named sub's guessed head (`my ($self) = @_`) is one where
  its body reads it as the invocant (`Question::ReadsAsMethod`): its class
  is the enclosing one.
- **A type is written** (`int c`, `Box b`): a declared bound, echoed.
- **The initializer spells it.** The walk of the declaring `=` mints
  `Initializer` on the symbol: `Literal` (`{…}`, `[…]`, `sub {…}`, `qr//`,
  `\@x`, a string, a number, `undef`, a list, an operator or a ternary over
  literals) hides the hint; `NamedClassCall(class)` (`Foo->new`,
  `__PACKAGE__->m`) hides it when the value is exactly that class, so
  `Foo->connect` returning `Foo` hides and `Foo->new` returning `Foo::Bar`
  shows. Nothing is decided by type alone: `my $n = $o->count` shows
  `: Numeric`, `my $n = 3` doesn't.
- **The sigil says it.** `%h` holding a hash or `@a` holding an array the
  hint can say nothing more about (`conventions::sigil_states`).

## Callables

- **Anonymous subs** get none at the `sub`: the reader is looking at the
  body, and wherever the value lands (a variable, a slot) shows its type.
- **Plugin-made** callables (framework namespace) return their own
  plumbing; hover carries what is useful.
- **A declared return** (`SymbolFlags::DECLARED_RETURN`: a pack's written
  return type, `-> int` / `: Foo`, or a Moo accessor typed by `isa`) is
  already on the declaration's line.
- **Fluent and `Self`** are one question, asked by calling the sub on a
  receiver of its own class that carries two marks no source mints: one
  on the value (`MarkScope::Value`), one on its class (`MarkScope::Class`).
  A construction (`ReturnExpr::New` for a receiver `bless`,
  `Callee::Construct` for `new static` / `cls()`) is a new value: it keeps
  the class's marks and drops the value's. So the answer follows the
  receiver through any calls in between:
  - the value mark comes back: the sub hands back its receiver, and the
    hint is the receiver's own spelling, `→ $self` (`$s`, `self`). `sub a
    { my $self = shift; return $self->f }` is fluent when `f` is. A
    closure over `$self` returns a code ref, and `$self = $self->up`
    returns whatever `up` does, so neither counts.
  - only the class mark comes back: `→ Self`, built on whatever class the
    call is made on (`bless {}, $class`, `$self->new`, `ref($self)->new`: the operand of `ref` reads under the same call). `Shop::Cart->new`
    spelled out keeps the class name: it doesn't follow a subclass.
- Hover reads the same answer (`FileAnalysis::return_relation`) on every
  path, so a call says `returns: Foo, its receiver `$self`` or `returns:
  Foo, the receiver's class (`Self`)`.
- Otherwise the return type, unless nothing is known. A sub that ends on a
  statement (`startup` ending on a route) shows that value too: it IS the
  return, and seeing it is how a reader notices a fall-through they didn't
  mean.

## Links

A label is rendered as parts (`TypeLabel`): text, and pieces that name
something declared (`LabelPart::Named`) — a recursion's back-reference
(`$n`, `tree()`) by the site its name carries, a class (`Shop::Item`, a
`Row<Product>`'s row, a ResultSet's base) by the class its type dispatches
on. Every string surface reads the same walk's text, so a label cannot say
one thing on the wire and another in hover. The adapter sends a hint whose
pieces locate as `InlayHintLabel::LabelParts`, each named piece carrying its
`location` (ctrl/cmd-click jumps there), and every other hint as a plain
string. A class locates through `class_definitions` — goto-type-definition's
projection — once per class per request, eagerly: the request has the index
in hand and the lookup is a candidate-table read plus a symbols scan.

## Not yet

- `TODO(pack-initializer-kind)`: packs mint no `Initializer`, so their
  scalars keep the blanket rule (no hint for a bare number or string).
- `TODO(pack-receiver-symbol)`: php never declares `$this`, so a method
  returning it has no receiver symbol to spell the hint by, and reads
  `→ Self`. The pack should mint the implicit receiver as a `RECEIVER`
  symbol, as Corinna's `$self` is.
- Argument types from callers (`@_` windows) wait for whole-program
  analysis; then they belong on the unpacked parameters.
- Whole-program analysis can tell a sub only called for its effects; its
  return hint can go then, never by guessing from the body.
