//! Stack headroom for recursion whose depth the input decides.

/// Headroom a recursive walk keeps before it switches to a fresh stack
/// segment. It must cover the deepest stretch between two re-entry points,
/// not one frame: in a debug build one `query_rec` hop is about 47 KiB
/// (`materialize_raw`'s frame alone is 29 KiB), and the work a hop does at
/// its leaf (an `invoke` folding its arms through a join, a deep clone)
/// takes it past 64 KiB (measured 2026-12-11, rustc 1.100).
const STACK_RED_ZONE: usize = 256 * 1024;
/// Size of each segment mapped once the red zone is reached.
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
    #[cfg(unix)]
    return if segments::remaining() >= STACK_RED_ZONE { f() } else { segments::run(f) };
    #[cfg(not(unix))]
    stacker::maybe_grow(STACK_RED_ZONE, STACK_SEGMENT, f)
}

/// What a level of nesting in a file may cost the recursions over it, all
/// their frames together. In a release build the dearest is a choice between
/// strings (`Builder::pattern_in`); a debug build's frames are several times
/// larger. A level costs only address space until a recursion reaches it.
const STACK_PER_LEVEL: usize = 16 * 1024;

/// Runs `f` on a stack that holds every recursion over a tree `levels` deep.
///
/// A reader of a tree measures its depth and runs everything that reads it in
/// here, so a function in there that calls itself for a child needs no guard
/// of its own. One whose depth is not the tree's (a chase through the bag, a
/// walk down a value) still calls [`with_stack_headroom`].
pub fn with_stack_for<R>(levels: usize, f: impl FnOnce() -> R) -> R {
    let need = STACK_RED_ZONE + levels * STACK_PER_LEVEL;
    #[cfg(all(any(test, debug_assertions), not(target_family = "wasm")))]
    let f = stretch::allowing(need, f);
    #[cfg(unix)]
    return if segments::remaining() >= need { f() } else { segments::run_sized(need, f) };
    #[cfg(not(unix))]
    stacker::maybe_grow(need, need, f)
}

/// The segments a thread's stack goes on in. A thread keeps the last one it
/// left: a walk whose loop sits right at the red zone moves on and back at
/// every step, and mapping a segment for each costs more than the step.
/// Mapping is paid for by depth so: a second one is mapped or unmapped only
/// after a walk through the whole of the first.
#[cfg(unix)]
mod segments {
    use super::STACK_SEGMENT;
    use std::cell::Cell;
    use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

    thread_local! {
        /// The lowest address the running stack may use, once asked for.
        static END: Cell<Option<usize>> = const { Cell::new(None) };
        static SPARE: Cell<Option<Segment>> = const { Cell::new(None) };
    }

    #[cfg(test)]
    thread_local! {
        pub static MAPPED: Cell<usize> = const { Cell::new(0) };
    }

    /// `size` bytes between two pages nothing may touch.
    struct Segment {
        mapping: *mut libc::c_void,
        guard: usize,
        size: usize,
    }

    impl Segment {
        fn map(size: usize) -> Self {
            #[cfg(test)]
            MAPPED.with(|m| m.set(m.get() + 1));
            // SAFETY: a fresh private mapping, of which only the part between
            // its first and last page is opened up.
            unsafe {
                let guard = usize::try_from(libc::sysconf(libc::_SC_PAGESIZE)).expect("a page size");
                let size = size.next_multiple_of(guard);
                let mapping = libc::mmap(std::ptr::null_mut(), size + 2 * guard, libc::PROT_NONE, libc::MAP_NORESERVE | libc::MAP_PRIVATE | libc::MAP_ANON, -1, 0);
                assert_ne!(mapping, libc::MAP_FAILED, "no memory for a stack segment: {}", std::io::Error::last_os_error());
                let segment = Segment { mapping, guard, size };
                let opened = libc::mprotect(segment.base().cast(), size, libc::PROT_READ | libc::PROT_WRITE);
                assert_eq!(opened, 0, "no memory for a stack segment: {}", std::io::Error::last_os_error());
                segment
            }
        }

        fn base(&self) -> *mut u8 {
            // SAFETY: the mapping is `size` and two guards long.
            unsafe { self.mapping.cast::<u8>().add(self.guard) }
        }
    }

    impl Drop for Segment {
        fn drop(&mut self) {
            // SAFETY: this mapping is the segment's own, and no stack runs on
            // it: `run` holds it while one does.
            unsafe { libc::munmap(self.mapping, self.size + 2 * self.guard) };
        }
    }

    /// How many bytes the running stack has left.
    #[inline]
    pub fn remaining() -> usize {
        let at = psm::stack_pointer() as usize;
        let end = END.get().unwrap_or_else(|| {
            // Asked first on the stack the system gave the thread.
            let end = at - stacker::remaining_stack().unwrap_or(0).min(at);
            END.set(Some(end));
            end
        });
        at.saturating_sub(end)
    }

    /// Runs `f` on a segment of its own.
    pub fn run<R>(f: impl FnOnce() -> R) -> R {
        // A thread whose locals are gone already maps one for itself.
        let segment = SPARE.try_with(Cell::take).ok().flatten().unwrap_or_else(|| Segment::map(STACK_SEGMENT));
        run_on(segment, f, |segment| {
            let _ = SPARE.try_with(|spare| spare.set(Some(segment)));
        })
    }

    /// Runs `f` on a segment of `size` bytes, unmapped once it is done.
    pub fn run_sized<R>(size: usize, f: impl FnOnce() -> R) -> R {
        run_on(Segment::map(size), f, drop)
    }

    fn run_on<R>(segment: Segment, f: impl FnOnce() -> R, after: impl FnOnce(Segment)) -> R {
        let mut f = Some(f);
        let mut out = None;
        let ran = on_segment(&segment, &mut || out = f.take().map(|f| f()));
        after(segment);
        if let Err(panic) = ran {
            resume_unwind(panic);
        }
        out.expect("the segment ran it")
    }

    fn on_segment(segment: &Segment, f: &mut dyn FnMut()) -> std::thread::Result<()> {
        let outer = END.replace(Some(segment.base() as usize));
        // SAFETY: the segment is page-aligned, open for all of its size and
        // borrowed here until the callback is done, which never unwinds.
        let ran = unsafe { psm::on_stack(segment.base(), segment.size, || catch_unwind(AssertUnwindSafe(f))) };
        END.set(outer);
        ran
    }
}

/// The stack used since the innermost `with_stack_headroom` above.
#[cfg(all(any(test, debug_assertions), not(target_family = "wasm")))]
mod stretch {
    use std::cell::Cell;

    thread_local! {
        /// Where that call's `f` began (0: none is open on this thread).
        static FROM: Cell<usize> = const { Cell::new(0) };
        /// The longest stretch `with_stack_for` made room for (0: none has).
        static ROOM: Cell<usize> = const { Cell::new(0) };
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

    pub fn allowing<R>(room: usize, f: impl FnOnce() -> R) -> impl FnOnce() -> R {
        struct Outer(usize, usize);
        impl Drop for Outer {
            fn drop(&mut self) {
                FROM.set(self.0);
                ROOM.set(self.1);
            }
        }
        move || {
            let _outer = Outer(FROM.replace(here()), ROOM.replace(room));
            f()
        }
    }

    #[track_caller]
    pub fn checked<R>(f: impl FnOnce() -> R) -> impl FnOnce() -> R {
        let used = FROM.with(Cell::get).saturating_sub(here());
        // unwinding, a drop comes through here with frames still standing
        assert!(
            used <= ROOM.get().max(super::STACK_RED_ZONE) || std::thread::panicking(),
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
