# ADR: Ignoring a finding by comment

```perl
# perl-lsp: ignore(unresolved-method) kids are always nodes here
push @atoms, @{ $kids[0]->query_atoms },
    @{ $kids[1]->query_atoms };
```

`perl-lsp: ignore(check-name) reason`, in any comment of any language. It
hides the report and nothing else: types, hover and completion do not change.

## A statement, not a line

A formatter moves an end-of-line comment to the last line of its statement
(perltidy, black and clang-format all do), and a third of findings do not sit
on that line. So the unit is what a formatter keeps together:

| The comment | covers |
|---|---|
| has its line to itself | the next statement, or the next item inside a list |
| follows code | the statement it follows or sits in |
| follows one item of a list | that item |
| is `ignore-file`, above the first statement | the file |

A body of several lines inside the covered text is not part of it: an ignore
on `if ($x->a) {` covers the condition. A body on one line is.

## The build records, the report decides

`build::ignore_comments` finds the comments and the text each is written on,
into `FileAnalysis::ignores`. One reader serves every language: the grammar's
part is `queries/<lang>/comments.scm` (what a comment is, what holds
statements), and the list and item rules are read off commas. A file that
never says `perl-lsp:` runs no query.

Whether a name is a check is asked when findings are reported
(`lsp::symbols::finding::reported`), the step `collect_diagnostics` ends with
for every language, so the editor and `--check` hide the same
findings. A finding is hidden when it starts in covered text.

Every finding is a `Finding`, made from a `Check` or by a plugin, so a check
that no ignore can name does not compile. A plugin's names are the ones its
`checks()` lists, and a diagnostic under any other is refused
(`plugin-system.md`).

## An ignore that hides nothing

- No name, a name no check has, or an `ignore-file` below the first
  statement: `bad-ignore`, a warning. An ignore of everything would hide the
  next bug too.
- A name whose check finds nothing in the covered text: `unused-ignore`, a
  hint, so a perl-lsp that got smarter never fails a build.

A leftover is reported only if it would be one anywhere. Before saying so the
check it names runs once more, on or off, so an ignore for a check that is off
here stays quiet. No other check runs for it. It stays quiet too where a module the file uses was not
found, since the finding may be missing for want of it.

## The quick fixes

"Ignore `<name>` here" is offered on every finding and writes the own-line
form, the one no formatter moves. It goes above the comments already over the
statement, which may be another tool's and speak of the next line. It is not
offered where such a line would not cover the finding: a statement that shares
its line with the brace of a longer body, or code inside a template's markup.
On an `unused-ignore`, the fix removes the name, or the comment when it says
nothing else.

`build::ignore_comments::line_above` places the comment by the same reading of
the tree that decides what it covers.

## Not honoured

`## no critic`, `@phpstan-ignore` and `# type: ignore` name other tools'
checks, and their forms without a name would hide ours. A comment can carry
both, theirs first: `## no critic (Policy) # perl-lsp: ignore(check)`.
