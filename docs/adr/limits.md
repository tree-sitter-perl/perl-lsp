# Known limits are rows in the code

What perl-lsp knows it gets wrong or leaves out is a row of
`src/model/limits.rs`, not a line at the end of a design note.

## Why

Parameter types from callers left out the calls a framework makes. The design
note said so, one line of the pull request said so, and nobody was asked. A
method called on an array was missed by three checks; one check's note listed
it, and the next check was written without anyone seeing that note. A line in a
document stops nothing.

## A row

```rust
ByReferencePlaces = "by-reference-places", Taken(Php), Loses {
    example: Gold("limit-php-by-reference-place"),
    loses: "a call that fills `$this->dog` by reference leaves it `Maybe<Dog>`",
    veesh: NotAsked,
};
```

- **Who closes it:** the work it belongs to, or `Fits` where nobody took it.
- **What a person loses**, with an example. The example is an xfail row in
  gold, over `gold-corpus/limits-fixture/`, so a fix is noticed when it lands.
- **Whether Veesh has answered.** `Accepted` holds the link to the card the
  answer was given on; `perl-lsp --limits` prints it.
- `Inside` is a limit no person sees, and says why that is so.

## What holds it

- A `TODO(tag)` with no row fails the tests, and so does a row nothing marks.
  Code can name its row directly, as `Limit::ByReferencePlaces`.
- `perl-lsp --limits --unanswered` fails while a row is `NotAsked`. CI runs it
  on every pull request and lets it fail the build only where the base is
  `main`, so work goes on elsewhere while the question is open.
- What was on `main` before the table is `ShippedUnread` or `ShippedFirst`, and
  passes. `what_shipped_unanswered_only_shrinks` pins both counts, so a new
  limit can't be filed there.

## What it does not catch

A case nobody thought of. That is caught only where the set is closed and the
code has to name every member of it. CI can't tell whether an `Inside` is true
or whether a link holds the answer it is said to; a reviewer reads those.
