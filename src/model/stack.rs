//! Stack headroom for recursion whose depth the input decides.

/// Headroom a recursive walk keeps before it switches to a fresh stack
/// segment. It must cover the deepest stretch between two re-entry points,
/// not one frame: in a debug build one `query_rec` hop is about 47 KiB
/// (`materialize_raw`'s frame alone is 29 KiB), and the work a hop does at
/// its leaf (an `invoke` folding its arms through a join, a deep clone)
/// takes it past 64 KiB (measured 2026-12-11, rustc 1.100).
const STACK_RED_ZONE: usize = 256 * 1024;
/// Size of each segment mapped once the red zone is reached. It is unmapped
/// when the recursion unwinds past it; a larger segment means a deep walk
/// crosses into a new one less often.
const STACK_SEGMENT: usize = 1024 * 1024;

/// Runs `f`, first moving onto a fresh stack segment if this thread is within
/// `STACK_RED_ZONE` of the end of its stack. Every recursion as deep as its
/// input (a chase through the bag, a walk down a value) calls this at its
/// re-entry point, so its depth is a work budget and not a function of the
/// thread's stack size or the build profile. `f` runs on the same thread, so
/// thread-locals are unaffected.
pub(crate) fn with_stack_headroom<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(STACK_RED_ZONE, STACK_SEGMENT, f)
}
