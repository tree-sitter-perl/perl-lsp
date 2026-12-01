# Paren census

A redundant paren around a value changes nothing in Perl (`($x)` is `$x`), so
it must change nothing in an analysis. This tool checks that over real code:
it wraps every call argument, assignment right side, return value and ternary
arm of a corpus in `( )` and compares `--equiv-dump` of the two spellings
with spans removed.

    scripts/paren-census/run.sh <file-list> [<work-dir>] [<perl-lsp>]
    EXAMPLES=4 scripts/paren-census/run.sh files.txt     # show what differs

It is a tool, not a test: a run takes a release build and a few minutes over
a few hundred files. Run it after touching `cst.rs`'s value accessors, the
capture seam, or a reader that walks raw children.

Reading the output: `files N differ M` per slot. Symbol ids shift when a
symbol is lost, so the per-kind counts under it overstate; the file count is
the honest number.

## Result (2026-12-01, 372 files, every 8th of a 2,986-file CPAN list)

| slot wrapped          | operands | files that differ |
|-----------------------|---------:|------------------:|
| assignment right side | 7,583    | 0                 |
| return value          | 1,493    | 0                 |
| ternary arm           | 1,086    | 0                 |
| call argument         | 6,849    | 2                 |

The two that remain are plugin query patterns that name a kind in an
argument slot (`arguments: (string_literal) @event` against
`$self->emit(('finish'))`). A pattern matches the tree as written; the
accessors cannot reach it.

How the build reads through the paren is in `CLAUDE.md` ("A redundant paren
is invisible to a value read").
