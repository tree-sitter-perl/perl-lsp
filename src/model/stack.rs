//! Stack headroom for recursion whose depth the input decides.

/// Headroom a recursive walk keeps before it switches to a fresh stack
/// segment. One `query_rec` hop costs about 5 KiB in a debug build and under
/// 1 KiB in release, so this is many hops of margin.
const STACK_RED_ZONE: usize = 64 * 1024;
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
