# ADR: Stored equations — a file's answer to an asked key, kept as its system

## Context

A cross-file type query asks a key of another file (`ConclusionKey`: a
member's return or held value, a sub by name, a type name). Answering it by
reading that file means decoding its bag and running the chase. Most asks
repeat across runs with the file unchanged, and most of a chase is decided
by the file alone: what it cannot decide is what the caller passes (the
receiver, the arguments) and what it would ask other files.

## Decision

For each key a reader asks of a file, the file keeps the chase's equation
system solved as far as the file decides it (`solver::stored`):

- the receiver is a free unknown (`engine::free(0)`), argument `n` is
  `free(1 + n)`;
- every question the file would put to the index (a call it cannot
  dispatch itself, a read of another file's attachment) is an aux unknown
  `AuxOp::Ask`, held by `IndexReads::residual` instead of answered;
- the rest is solved.

The row is a `StoredRow`: `System { term, eqs }` (aux names renamed to
`AUX_BASE + i`), `Nothing` (the file answers nothing whatever is passed), or
`Decode(Unstorable)` (the system names something only the file's bag can
read: a lazy write's site, a handed-out frame, a deferred frame, a callee
of its own, a local read, a filled call). A refusal is counted under
`stored.refused.*`; `Spent` (a budget cut) is never kept.

A reader loads the system under fresh names, binds the frees to its own
receiver and arguments, and answers it with its own index
(`ReducerRegistry::answer_residual`): an `Ask` goes through the reader's
ladder, a `Send` dispatches on the bound receiver. It never decodes the
file. An `Ask` the index answers nothing for is no answer, and so is every
step on it. The fill loop runs solve → fill until nothing new
(formalisms `Solver/Demand.lean`: `demand_exact`, `demand_open_wrong`).

### The key

`StoredKey` = `(ConclusionKey, receiver passed?, nargs, gives, arity
band, demand)`: the shape of what the reader passes, never its values, so
one row answers every caller with that shape.

`gives` says what each argument place's syntax gives where its value does
not say (`InferredType::gives`): one value, a list, or a call's. A row holds
one free binder for each place, and `@_` is a term over them: the list the
places give (`InferredType::listed`), read once the reader's values are in.
So `f(two())` with `sub two { (3, 'x') }` fills `$_[1]` and `$_[2]` whether
the reader learned what `two` gives from its file or from its row.

### Where rows live

Table `stored_systems(path, key, source_fingerprint, row)` in the derived
store, every tier (`index/module_cache/stored_store.rs`,
`index/stored_rows.rs`). A miss reserves the key (an in-memory set, so two
asks never solve one key at once; others read the bag meanwhile), records
the residual, writes the row at once and answers from it. A hit reads the
row and no bag.

A row is stamped with `FileAnalysis::equations_stamp`: a hash of the
file's bag as sealed at build and of what the query context hands out
beside it (scopes, symbols, packages), since an answer reads those too. An enriched copy has no
stamp (its bag is not the one a row was solved from), so it neither reads
nor writes rows. A row whose stamp differs is not read. Rows of a file the
store forgets go with it (`forget_stored_rows`). The derivation fingerprint
(`schema::derivation_fingerprint`: the derivation sources, the
answer-steering flags, the query budgets) clears the table when it moves;
blobs are kept.

## Constraints

- **The build observes.** A row is written only when a reader asks, from
  the same chase the reader would run; nothing is baked at build.
- **No answer is narrower than reading the file.** A system that names the
  file's bag is refused, not approximated.
- **Order-free.** Which ask records a row first varies run to run; the
  answer it gives does not (the reader solves the same system the recorder
  did).

## Open

- A reader's solve over a large system costs more than a decode on some
  dependencies (Math::BigFloat); rows that fail to answer at read time
  should be decided when recorded.
- Rows are never collected beyond their file being forgotten or the
  derivation fingerprint moving.
