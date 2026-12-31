# ADR: The static Linux build runs on jemalloc

The Linux downloads are static musl builds, so that one file runs on any
distribution. musl's `malloc` takes one lock for the whole process, and the
indexer, the checks and the parser allocate from every thread. On four cores a
first `--check` of Conch took 98 s, against 70 s for the same binary on one
core and 22 s for a glibc build on four (2026-12-30).

musl builds use jemalloc instead. Every other target keeps its system
allocator.

- **The target chooses.** The dependency and the `#[global_allocator]` in
  `main.rs` are both under `cfg(target_env = "musl")`. No feature or build flag
  names it, so no release command can leave it out.
- **The C libraries use it too.** tree-sitter, SQLite and zstd call `malloc`
  themselves. `unprefixed_malloc_on_supported_platforms` makes that jemalloc's
  `malloc`; with only the Rust side moved, Conch still took 25 s, not 21.
- **Page size.** jemalloc fixes the largest page it supports when it is built,
  and refuses to start on a machine with bigger ones. Its configure script
  picks 64 KB for aarch64 Linux, whatever the build machine has, which covers
  4, 16 and 64 KB kernels. Never set `JEMALLOC_SYS_WITH_LG_PAGE` below 16 there.
- **ARM needs a static configure.** jemalloc's configure script links small test
  programs, and on aarch64 musl a dynamic link of GCC's atomics fails, so the
  build stops at "Don't have atomics implemented on this platform".
  `.cargo/config.toml` has it link statically, as we do. A cross build on a box
  without musl's shared library hides this; GitHub's ARM runner shows it.

Every other CI job runs a glibc build, which cannot show any of this. After
each merge to `main` or `next`, `linux-download.yml` builds both files through
the release's own steps, checks Mojolicious with them, and fails if the threads
wait more than 100,000 times. It counts waits because they hardly depend on the
runner, as seconds do.

## What it costs

An allocator that is fast across threads keeps freed memory per thread.
jemalloc gives it back after ten seconds. In an editor session of 1,000 hovers
on Bugzilla the peak was 1.6 GB resident, against 1.1 GB with musl's allocator
and 2.4 GB with glibc's. `MALLOC_CONF=narenas:4,dirty_decay_ms:1000` in the
environment brought it to 1.35 GB, with a first check up to 15% slower in one
run. The build ships jemalloc's own settings.

## The others tried

- **mimalloc 3** is as fast. An idle server that had just indexed Bugzilla held
  1.58 GB with it, 1.21 GB with jemalloc and 1.36 GB with glibc.
- **snmalloc** needs a C++ compiler for musl, which `musl-tools` lacks.
