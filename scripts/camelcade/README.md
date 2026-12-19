# Camelcade comparison (`scripts/camelcade/`)

Measures a Perl language server against the test data of the IntelliJ Perl
plugin, [Camelcade](https://github.com/Camelcade/Perl5-IDEA). Its fixtures
pair a Perl snippet with the answer IntelliJ gives there, so each one is a
question with a known answer: where a name resolves, what completion offers,
what hover shows, what a rename changes, which parameter signature help
marks.

```
git clone https://github.com/Camelcade/Perl5-IDEA ../Perl5-IDEA
cargo build --release
scripts/camelcade/lsp-gaps.pl --server target/release/perl-lsp --fresh --settle 12 \
    --report camelcade.md
```

The full header of `lsp-gaps.pl` lists every option. The ones that matter:

- `--fresh --settle 12`: a new server and an empty workspace for each
  fixture, asked once the server has no work-done progress open (the
  workspace index) and has been idle (no CPU for 0.3 s, at most 12 s).
  perl-lsp resolves `use`d modules in the background and announces nothing
  when done. With one server for the whole run, a fixture's score depends
  on which modules earlier fixtures loaded.
- `--set`: which sets to run, comma-separated; all of them by default.
- `--only NAME` and `--verbose`: one fixture, with every answer printed.
- `--server` several times: the servers are combined, as an editor running
  them side by side would combine them (locations and completion items
  merged; hover and signature help from the first server that answers;
  rename from the servers whose `prepareRename` accepts the position).

## Sets

| set | fixtures | request |
|---|---|---|
| `resolve` | `resolve/perl` | `textDocument/definition` at every reference IntelliJ resolves |
| `references` | `resolve/perl`, inverted | `textDocument/references`: every reference IntelliJ resolves to one target must be among the answer |
| `completion` | `completion/perl` | `textDocument/completion` at `<caret>`: each lookup IntelliJ lists must be offered |
| `hover` | `documentation/perl/quickdoc` | `textDocument/hover`: a non-empty answer where IntelliJ has a doc |
| `rename` | `rename/perl` | `textDocument/rename` at `<caret>`, its edits applied: each line IntelliJ's rename changes must come out the same |
| `signature` | `parameterInfo`, and the builtins with parameter info | `textDocument/signatureHelp` at each `<caret>`: IntelliJ's parameter count and active parameter |

The report gives per set the fixtures, the expected answers, the hits and
the rate, and the answers given where Camelcade expects none (an answer
Camelcade lacks is not always wrong; a change that moves this count wants a
look). Per fixture it lists the first misses.

## Comparing two builds

Run both builds with the same options and diff the per-fixture lines the
script prints to stderr:

```
for b in base head; do
  scripts/camelcade/lsp-gaps.pl --server /tmp/perl-lsp-$b --fresh --settle 12 \
      --set resolve,references --report /tmp/$b.md 2> /tmp/$b.log
done
diff <(grep -E '^(resolve|references) ' /tmp/base.log | sort) \
     <(grep -E '^(resolve|references) ' /tmp/head.log | sort)
```

## How it scores

- **Completion:** IntelliJ's lists hold everything its fuzzy matcher
  accepts, while an LSP client filters by the typed prefix. So after a typed
  word, only lookups starting with it count. A label matches with its sigil,
  receiver (`$obj->`) and qualifier stripped. An element form (`$array[`,
  `$hash{`) matches IntelliJ's name plus tail (`[]`, `{}`).
- **Rename:** the new name is the one Camelcade's test uses (`NewName`
  unless the test names another). A line changed that IntelliJ leaves alone
  is an extra answer. Lines that are Camelcade's own `#@type` annotations
  are counted apart, not expected.
- **Signature help:** only the parameter count and the active parameter
  are compared, not how a parameter is spelled. A caret where IntelliJ
  shows nothing scores an answer as extra. Files the IntelliJ test copies
  into the project (`definitions.pl`, `TestFirst.pm`) are in the workspace
  before the server starts.
- **Library targets:** a resolve target in a module outside the fixture is
  counted apart (`ext`). A server without that module installed can't reach
  it.
- **Camelcade's own plugins:** many fixtures exercise Camelcade's
  framework support (Moose, Exception::Class, POSIX exports, ...). perl-lsp
  covers those through plugins, so a run without matching plugins scores
  them as misses.
