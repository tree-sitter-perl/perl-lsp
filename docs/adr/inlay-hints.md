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
- **It is a receiver.** `SymbolFlags::RECEIVER` (`$self`, `$class`, a
  Corinna `method`'s implicit `$self`): its class is the enclosing one.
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
- **Fluent:** when every way out hands back the callable's own receiver,
  never written after its binding, the hint is that receiver's spelling,
  `→ $self` (`$this`, `self` elsewhere). A closure returning its outer
  sub's `$self` doesn't count.
- **`→ Self`:** when the result is built on whatever class the call is
  made on (`bless {}, $class`). The question is asked by calling the sub
  on a receiver carrying a mark no source mints and seeing the mark come
  back, so it holds exactly where the receiver flows to the result.
  `Shop::Cart->new` spelled out keeps the class name: it doesn't follow a
  subclass.
- Otherwise the return type, unless nothing is known. A sub that ends on a
  statement (`startup` ending on a route) shows that value too: it IS the
  return, and seeing it is how a reader notices a fall-through they didn't
  mean.

## Not yet

- `TODO(pack-initializer-kind)`: packs mint no `Initializer`, so their
  scalars keep the blanket rule (no hint for a bare number or string).
- `TODO(self-through-receiver-var)`: `ref($self)->new(...)` builds on the
  receiver's class, but `$self` holds its declared class rather than the
  receiver the call is made on, so it reads as the class, not `Self`.
- Argument types from callers (`@_` windows) wait for whole-program
  analysis; then they belong on the unpacked parameters.
- Whole-program analysis can tell a sub only called for its effects; its
  return hint can go then, never by guessing from the body.
