# Lazy right sides

A slot write's right side is typed when a read opens the slot, not when the
write is laid. `$x->{_m} = $LIB->_mul($x->{_m}, ...)` costs nothing until
something reads `{_m}`; a read of `$x` that only wants its class, its keys or
another slot never types it. Math::BigFloat and Math::BigInt spend nearly all
their time typing right sides nobody reads (cloud box, 2026-12-16:
BigFloat 151 s eager vs 34 s lazy, BigInt 21 s lazy).

## The term

`InferredType::Lazy(LazyRhs)` (`model/witnesses/lazy.rs`): the write's
expression, the element of it the slot takes, and the binders of the query
that laid it (point, receiver, arguments). Forcing it asks that expression
under those binders, the same question the eager lay asks, so a forced term
answers what the eager lay would. The binders travel with the term, so the
laying frame reads none of them for the term's sake and its memo key stays
exact.

The term names its bag by `BagId`, its file and content, so a copy of the
analysis moved, cloned or read back from disk between laying and forcing is
the same bag. A chase over any other bag
cannot force it: it reads the top (`lazy_rhs.foreign_bag`, a debug assert),
which is why every value crossing a bag is forced first.

A term never leaves the registry: it does not serialize, and every boundary
below forces it.

## Laying

`laid_value` lays a term only for a write whose last hop is a slot (`Hash`,
`Index`, `AnyKey`) and that no solver system holds by name (the base, the
receiver and the arguments name no pass). Everything else is typed as laid:
writes whose value decides structure (push, merge, splice, escapes) and
writes onto a pass, which are already terms of the system.

A write or an escape that goes *through* a slot holding a term types the term
first. An escape that *ends* on one (`$h{k} = f(); g($h{k})`) looks into
nothing: the term stays, marked `opened`, and the value is opened when a read
types it.

A slot right side that answers nothing writes the top, laid lazily or not: a
value nothing names is the top, as the solver reads it.

## Forcing

- **A read that opens a slot.** Every frame forces the terms at its answer's
  top (`force_top`: through `Open`/`Optional`/`Hopefully`/union arms, never
  inside a container).
- **A frame that forces**, and every answer leaving the registry: the
  variable/place entries in `query.rs`, the effect query, and the two places
  a chase answers from another bag. These force everything (`force_all`), so
  no consumer (hover, diagnostics, `Surface::project`, `--equiv-dump`) sees a
  term.
- **A solver system.** The solver spells only its own types, so before a
  system solves (`solve_frame_system`) its body, every aux unknown's base and
  written value and every frame set aside in it are forced.

A force runs in its own opaque frame. A forced value is renormalised where
forcing can leave a spelling the join would not make (`rejoin_forced`). One
shared container forced twice in a query forces once (`QueryState::forced`,
held for the query, only for answers that name no pass): a callable's answer
read at two call sites stays one shared value.

## What differs from eager

The eager lay types the right side inside the read of the place it writes,
where a read of that same place is a cycle the guard cuts. A force runs
after, outside that cycle. So an answer can differ where the eager one was cut
on its own place: on the 240-file eq set the on/off dumps differ in 705
answers. 599 of them mean the same (le both ways), 48 are answers the eager
path cut to nothing, 47 are wider, and 11 are narrower, all one
`$attrs->{from} ||= [...]` site where the eager answer joined its own cut
read and the lazy one equals the expression asked by itself.

## Not built

- The union and list caps count a term as an arm, so a value holding terms
  can widen a step early. Sound, rarely met.
- A whole-value consumer still forces everything it is handed: hovering `$x`
  or projecting the Surface types every slot. Class-only consumers taking an
  unforced answer is the next lever if measurements ask for it.
