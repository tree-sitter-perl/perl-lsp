//! How often each callable was asked in the pass over a file that is
//! open on this thread: a file is slow because one answer is hard or because
//! many are asked, and only a count tells the two apart. Whoever asks one
//! counts it here; the slow-file report (`slow_files`) says the largest.
//!
//! A tally holds one entry per callable its pass asked, and ends with it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;

/// By a number of the counter's choosing, the same for the same callable.
#[derive(Default)]
struct Tally(HashMap<u64, Counted>);

struct Counted {
    name: String,
    times: u32,
}

impl Tally {
    fn add(&mut self, key: u64, times: u32, name: impl FnOnce() -> String) {
        self.0.entry(key).or_insert_with(|| Counted { name: name(), times: 0 }).times += times;
    }

    /// The `n` largest.
    fn most(&self, n: usize) -> Most {
        let mut all: Vec<&Counted> = self.0.values().collect();
        all.sort_by(|a, b| b.times.cmp(&a.times).then(a.name.cmp(&b.name)));
        Most { total: self.0.values().map(|c| c.times).sum(), named: all.into_iter().take(n).map(|c| (c.name.clone(), c.times)).collect() }
    }
}

/// How many calls a pass asked, and which most often.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Most {
    pub total: u32,
    pub named: Vec<(String, u32)>,
}

/// `901 calls asked: round (Math::BigInt) 900 times, new once`; nothing
/// where nothing was counted.
impl fmt::Display for Most {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, (name, times)) in self.named.iter().enumerate() {
            match i {
                0 => write!(f, "{} {} asked: ", self.total, if self.total == 1 { "call" } else { "calls" })?,
                _ => f.write_str(", ")?,
            }
            write!(f, "{name} {}", so_often(*times))?;
        }
        Ok(())
    }
}

thread_local! {
    /// One per pass open on this thread, the innermost last.
    static OPEN: RefCell<Vec<Tally>> = const { RefCell::new(Vec::new()) };
}

/// The callable `key`, called `name`, is asked once more.
pub fn count(key: u64, name: impl FnOnce() -> String) {
    OPEN.with(|o| {
        if let Some(tally) = o.borrow_mut().last_mut() {
            tally.add(key, 1, name);
        }
    });
}

/// How often `key` was asked in the pass open here.
pub fn times(key: u64) -> Option<u32> {
    OPEN.with(|o| Some(o.borrow().last()?.0.get(&key)?.times))
}

/// The `n` asked most often in the pass open here.
pub fn most(n: usize) -> Most {
    OPEN.with(|o| o.borrow().last().map(|t| t.most(n)).unwrap_or_default())
}

/// The tally of one pass, until drop. What a pass inside another counted is
/// the outer one's too, as its time is.
#[must_use]
pub(super) struct Counting(());

pub(super) fn counting() -> Counting {
    OPEN.with(|o| o.borrow_mut().push(Tally::default()));
    Counting(())
}

impl Drop for Counting {
    fn drop(&mut self) {
        OPEN.with(|o| {
            let mut open = o.borrow_mut();
            let Some(done) = open.pop() else { return };
            if let Some(outer) = open.last_mut() {
                for (key, c) in done.0 {
                    outer.add(key, c.times, || c.name);
                }
            }
        });
    }
}

pub fn so_often(times: u32) -> String {
    match times {
        1 => "once".to_string(),
        n => format!("{n} times"),
    }
}

#[cfg(test)]
#[path = "tally_tests.rs"]
mod tests;
