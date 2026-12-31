# vendor/

## tree-sitter/

The `tree-sitter` crate 0.27.3, exactly as crates.io ships it, except for
`src/query.c` and eight `cfg` lines in `binding_rust/lib.rs`.
`tree-sitter-query-analysis.patch` is the first change, written against
upstream's `lib/src/query.c`; `tree-sitter-wasm-threads.patch` is the second
(see "Threaded wasm" below). `Cargo.toml`'s `[patch.crates-io]` points
every build from this repo here. `cargo install perl-lsp` builds the published
crate, which drops the patch and uses crates.io's tree-sitter, so the gold job
builds that way too.

**What it changes.** Compiling a query (`Query::new`) checks each pattern step
against the grammar's parse table. To do that, `ts_query__perform_analysis`
lists the successors of a parse state: it reads every lookahead of the state and
binary-searches the subgraph for each one. The same (subgraph, state, child
index) comes up again for pattern after pattern. The patch makes each
`AnalysisSubgraph` remember the answer the first time (`successors`, sorted,
pointing into `edges`), and the analysis loop reads that list. The edges come
out the same and in the same order, so the compiled query is the same. The list
is freed with the subgraphs at the end of `ts_query_new`. Nothing is static or
shared between threads.

**Why.** Every test process and every server start compiles the query documents
of its languages, and most of that time is this analysis.

**Checked (2026-12-31, 4-core cloud box).** A fingerprint of every compiled
field (steps, both guaranteed flags, non-local, pattern map, repeat symbols)
matched stock 0.25.10's for 22 query documents, each of their patterns compiled
alone (1,324 queries), and 8,000 random queries over four grammars (about three
quarters of them refused, with the same error at the same offset). No memory is
left after any document. Release build, median of three loads:

| document | stock | patched |
|---|---|---|
| cpp skeleton | 637 ms | 277 ms |
| php skeleton | 442 ms | 120 ms |
| python skeleton | 88 ms | 35 ms |
| perl skeleton | 58 ms | 18 ms |
| perl ctl | 73 ms | 22 ms |
| perl flow | 25 ms | 10 ms |

Peak memory while loading goes up by at most 0.8 MB (C++). Memory held after the
load is the same.

**Upstream.** The same change applies to tree-sitter master (c027b123).
tree-sitter issue 6112 reports the same slowness. Drop this directory once a
tree-sitter release perl-lsp depends on has the fix.

**Interaction.** An edge holds an index into the subgraph's `nodes`, so `nodes`
must not change once the analysis starts. That holds today, because they are all
built before the first analysis, but nothing enforces it. After every
tree-sitter upgrade, rerun the checking build in the project's
`bench/tree-sitter-query-load-2026-12-27/side-effects-2026-12-31/` (it
compares every answer the memo gives with stock's own lookup), and the threaded
wasm check (`thr.c`, `thr.mjs`) in the same folder.

## Threaded wasm

From 0.27, `Language`, `Parser` and the two lookahead iterators are `Send` and
`Sync` everywhere but on wasm. Our wasm build (`wasm32-wasip1-threads`) is
threaded and shares a `Language` between Rayon workers (`cst::is_perl`'s
static, the C++ header gather's pooled parsers), so it stopped compiling. The
patch keeps upstream's exclusion only for wasm without the `atomics` feature,
which has no threads to share with; with threads, these types are `Send` and
`Sync` as they were in 0.25.10, which the wasm build used. The C library's
reference counts use real atomics under clang, and wasip1's `malloc` is
thread-safe; the crate's own non-thread-safe allocator shim is compiled only for
`wasm32-unknown-unknown`. `cargo install` builds natively, where nothing
changes.

The same upstream change (tree-sitter PR 5851) makes `tree.language()` and
`node.language()`, asked on another thread than the one that parsed the tree,
return a copy of the grammar without its lexer and scanner: a different
pointer, so it compares unequal to the grammar. Compare grammars by name
(`cst::is_perl`), never by `Language` equality. Checked with wasmtime 40 on a
wasip1-threads build, 2026-12-31.
