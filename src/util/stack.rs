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
///
/// A build with debug assertions checks the claim `STACK_RED_ZONE` makes: a
/// stretch longer than it panics at its end, where a release build would
/// overflow or not by how full the segment happened to be.
#[track_caller]
pub fn with_stack_headroom<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(all(any(test, debug_assertions), not(target_family = "wasm")))]
    let f = stretch::checked(f);
    stacker::maybe_grow(STACK_RED_ZONE, STACK_SEGMENT, f)
}

/// The stack used since the innermost `with_stack_headroom` above.
#[cfg(all(any(test, debug_assertions), not(target_family = "wasm")))]
mod stretch {
    use std::cell::Cell;

    thread_local! {
        /// Where that call's `f` began (0: none is open on this thread).
        static FROM: Cell<usize> = const { Cell::new(0) };
    }

    #[inline(never)]
    fn here() -> usize {
        let on_stack = 0u8;
        std::hint::black_box(&on_stack) as *const u8 as usize
    }

    struct Outer(usize);

    impl Drop for Outer {
        fn drop(&mut self) {
            FROM.with(|f| f.set(self.0));
        }
    }

    #[track_caller]
    pub fn checked<R>(f: impl FnOnce() -> R) -> impl FnOnce() -> R {
        let used = FROM.with(Cell::get).saturating_sub(here());
        // unwinding, a drop comes through here with frames still standing
        assert!(
            used <= super::STACK_RED_ZONE || std::thread::panicking(),
            "{used} bytes of stack since the last `with_stack_headroom`: a recursion between the two never calls it"
        );
        move || {
            let _outer = Outer(FROM.with(|from| from.replace(here())));
            f()
        }
    }
}

#[cfg(test)]
#[path = "stack_tests.rs"]
mod stack_tests;
