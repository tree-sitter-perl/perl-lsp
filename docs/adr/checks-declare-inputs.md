# ADR: Checks declare what they read

A check free to ask the engine anything hides what it costs: one that is off
can still do its work, and a new one can slow every file without a trace. So a
check is a row in one table and a plain function:

```rust
OptionalDeref INFORMATION on(|o| o.optional_deref) reads(Derefs) => derefs::optional;
```

The row says when it is on, what it reports at and which **inputs** it reads.
The function is handed those inputs and a place to put findings, and nothing
else: no analysis, no index, no type query. Reading an input the row does not
list does not compile.

`lsp/symbols/checks/mod.rs` holds the rows and the one place they run,
`inputs.rs` the inputs. The names a finding may carry stay in
`model/checks.rs`, which ignore comments and plugins read.

## An input

An input is a question the model answers about a whole file, with the answers
in plain words: `Derefs` is each deref with what it does to its value. It is
worked out the first time a check that is on reads it, once, and dropped when
the file is done. One no enabled check reads is never worked out. An answer
only a message needs (the arms a deref dies on, as text) is asked of the input
when the message is written, and is charged to the input.

Asking the model is an input's job alone, so a new cost has a name. A check
that needs a new fact adds an input or a field on one.

## What it costs, by name

- `--check --timings` prints the time of each input and each check over the
  run, and which checks read each input. A part's time leaves out the parts
  inside it, so the lines add up. They are not savings: inputs share the
  engine's cached answers, so the first to ask pays for the next.
- The slow-file report says which part a slow file was on.
- Under the ghost counters, an input's steps and rows are counted as
  `input.<name>.work`, and `stress/shapes/growth.tsv` holds that to the growth
  of the source. An input with no row there fails a test.

## Limits

A check can still loop badly over its own inputs. Its own time shows it;
nothing prevents it. A file's inputs live until its last check has run.
