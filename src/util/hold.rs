//! A thread-local flag set for as long as a guard lives.

use std::cell::Cell;
use std::thread::LocalKey;

/// Puts back what `key` held when it drops.
#[must_use = "the flag is put back as soon as the guard drops"]
pub struct Held<T: Copy + 'static> {
    key: &'static LocalKey<Cell<T>>,
    outer: T,
}

/// `key` holds `value` until the guard drops. A panic is caught per file and
/// its thread goes on to the next one, so a flag set here and put back by a
/// later statement would stay set for every file after it.
pub fn hold<T: Copy + 'static>(key: &'static LocalKey<Cell<T>>, value: T) -> Held<T> {
    Held { key, outer: key.replace(value) }
}

impl<T: Copy + 'static> Drop for Held<T> {
    fn drop(&mut self) {
        // A guard that outlives the thread's locals has nothing to put back.
        let _ = self.key.try_with(|c| c.set(self.outer));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        static FLAG: Cell<u32> = const { Cell::new(0) };
    }

    #[test]
    fn a_flag_is_put_back_when_its_region_ends_early() {
        let _outer = hold(&FLAG, 1);
        let ended = std::panic::catch_unwind(|| {
            let _inner = hold(&FLAG, 2);
            assert_eq!(FLAG.get(), 2);
            panic!("a file's analysis panicked");
        });
        assert!(ended.is_err());
        assert_eq!(FLAG.get(), 1, "the region around it still holds its own value");
    }
}
