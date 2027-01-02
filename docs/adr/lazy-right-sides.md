# Lazy right sides

A slot write's right side is typed when a read opens the slot, not when the
write is laid. `$x->{_m} = $LIB->_mul($x->{_m}, ...)` costs nothing until
something reads `{_m}`; a read of `$x` that only wants its class, its keys or
another slot never types it. Math::BigFloat and Math::BigInt spend nearly all
their time typing right sides nobody reads (cloud box, 2026-12-16:
BigFloat 151 s eager vs 34 s lazy, BigInt 21 s lazy).

## The term

`LazyRhs` (`model/witnesses/lazy.rs`) is the write's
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

## One slot, many writes

`$h->{k} = f($n - 1) if $n == 1;` on N lines leaves N right sides the slot may
hold. They are one value, `InferredType::Lazy(RightSides)`
(`model/witnesses/right_sides.rs`): a set kept as a trie over the terms'
digests, so one set is one tree whatever order the writes were met in, and a
write adds one path of the tree and shares the rest. Two lazy arms cannot stand
side by side in a union, since every union is made by `Value::union_of`, which
folds them.

Typing a set of two or more is a question of its own
(`WitnessAttachment::RightSides`), the join of its two halves, each a question
too. The halves part by where the right sides stand in the file, the last
first, so a set is read alike whatever path the file has. Where they part
changes with a line added above, so a half is a step of the join and is not
widened (`join_step`): five classes in
one half and the parent they share in the other are that parent. The whole is
widened once, where the slot is read (`force_lazy`). So however many reads open
the slot, each write is typed once, and the sets two reads share are answered
once. Where the right sides come back to the slot (`f` above reads its own
answer), the question is open when they ask it again: they name it, and the
slot is solved as one unknown. The set a recursive call reads carries that
call's arguments, so an open set is met by where its terms stand
(`RightSides::sites`), as every other question of a body is (`VisitedKey`).
A right side can also type as a value that holds it again (`$h->{k} = [f()]`):
the second time a solve meets one, it is an unknown of the system, not a copy
of its value (`TypedLazies`). Asked a term at a
time, each term reached the slot again with every term but itself still to
type, N levels deep, and each read did all of it anew (128 lines ran past
40 s; they take 5,121 steps, and 16 lines take 641; 2026-12-25).

Nothing types a right side before a read opens its slot. Typing the fullest
slots as the writes were laid kept the sets small, and was wrong: laid in the
middle of the sub's own question, a term answers what that question has so
far, so the slot held one value or another by what was asked first (Lean:
`Solver/Early.lean`, `strict_wrong`, `guard_wrong`).

## Laying

`laid_value` lays a term only for a write whose last hop is a slot (`Hash`,
`Index`, `AnyKey`) and that no solver system holds by name (the base, the
receiver and the arguments name no pass). Everything else is typed as laid:
writes whose value decides structure (push, merge, splice, escapes) and
writes onto a pass, which are already terms of the system.

A write or an escape that goes *through* a slot holding a term types the term
first where the slot is closed: the write may die on all it holds. An open
slot leaves something whatever its terms type as, and a big object is written
through open slots at every step, so nothing is typed there: a write through
one passes the terms by, and a dereference is noted on each (`past`) and
applied once the term is typed. Without the note a `{}` would come back past
`@{ $self->{line} }`, and only for the question asked first; typed at the
write instead, two files of FHEM that share a package ran out of memory
(2026-12-29). An escape that *ends* on one (`$h{k} = f(); g($h{k})`) looks into
nothing: the term stays, marked `opened`, and the value is opened when a read
types it.
What a use or a test says of the slot where it is read
(`registry::meet_all`) is noted on a term the same way, whichever use it is.

A slot right side that answers nothing, or never finishes (`$x->{k} =
$n->{k}` on a number), writes the top, laid lazily or not (`slot_value`): a
value nothing names is the top, as the solver reads it. `Never` in the slot
would take the container with it, and only where it is typed as laid, so an
answer would turn on whether the container was still being solved.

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
- **A slot holding more terms than a union keeps kinds.** `$h{$k} = {…}` a
  thousand times leaves one slot with a term from each, and every later write
  would copy them all. Past `UNION_WIDTH_CAP` the slot's terms are typed where
  the write is laid (`force_crowds`), so it holds a few kinds however many
  writes there are. `NodeMark::Crowded` says which values hold such a slot.

A force runs in its own opaque frame. One shared container forced twice in a query forces once (`QueryState::forced`,
held for the query, only for answers that name no pass): a callable's answer
read at two call sites stays one shared value.

## Asking for less than the whole

What a reader asks for is part of its question (`Reads`), so an answer that
leaves the registry has only what was asked in it:

| Asks | Types |
|---|---|
| `Whole` | every slot |
| `Keys` | none; the key names are there, their values read as the top |
| `Top` | none, and a key may be missing: the read of a key nothing writes |
| `Kind` | none, and no write to a part is taken: an undef told here may have been made a container |
| `Under(keys)` | the slots those keys go through |

A partial answer looks like a whole one, so its reader must not look further
than it asked. `Top` answers come wrapped (`model/file_analysis/top.rs`) in a
type with no way to a slot or a key. A reader of `Under` or `Keys` is handed
the value itself; there are few, and each asks for the key it then reads.

The whole value is spelled `_whole` and `layering_tests::a_whole_read_says_why`
counts the callers. The cost this guards: a lint that asks each of a table's N
keyed reads for the whole table types N slots N times. A callback table of 32
entries typed 1,245 right sides that way and types 222 asking by key
(2026-12-24).

`Top` takes the writes under a computed key, and in a loop the solver needs
their right sides typed. A reader that needs only the kind or the class asks
`Kind` first (`FileAnalysis::expr_kind`), and `Top` where the value may be
undef. JSON::PP fills a hash with `$o->{$k} = value()` and passes it
on: checking the file took 9 s by `Top`, through Math::BigInt, and takes 0.5 s
(2026-12-30).

A question about one key is nobody else's: N reads of N keys each walk the
value's writes. So a reader that can stop early on a question they all share
asks it first. The key lints ask `Top` whether the hash is closed before they
ask for their key; without it, a value handed to 600 calls with a read after
each took over 20 s, and takes 1 s (2026-12-24).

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

- A whole-value consumer still forces everything it is handed: hovering `$x`
  or projecting the Surface types every slot.
