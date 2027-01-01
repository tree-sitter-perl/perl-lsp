//! Names the files a run is slow on, while it runs and again at its end.
//!
//! Always on: a file that takes seconds is worth a line whether or not
//! somebody set a variable beforehand, and a run that never finishes never
//! reaches a report at its end. A pass over a file holds a [`Pass`]; one
//! thread looks at every open pass a few times a second, says which have run
//! past the limit, and notes which other file each is reading just then, so a
//! file that is slow because of a module it uses names the module.
//!
//! Open a pass through `timings::current_file_scope`, which also names the
//! file for the other instruments.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use super::settings::Instrument;
use super::tally;

/// How often the open passes are looked at.
const TICK: Duration = Duration::from_millis(50);
/// Files listed at the end of a run.
const LISTED: usize = 10;
/// Other files named beside a slow one.
const NAMED: usize = 3;
/// A file with a smaller share of the time than this is not named.
const LEAST_SHARE: u32 = 5;

/// What is being done with the file.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Work {
    /// Parsed and built into an analysis.
    Reading,
    /// Its warnings worked out.
    Checking,
    /// Its symbols' uses counted, one symbol a pass.
    Counting,
    /// Read for the uses of a name asked for.
    Searching,
    /// A request about it answered: the request's name.
    Answering(Cow<'static, str>),
}

impl Work {
    /// Whether one job on the file is many passes, so that its time is their
    /// sum. Such work is kept for every file it touches, slow or not, until
    /// the process ends: only a batch run may do it.
    fn adds_up(&self) -> bool {
        matches!(self, Work::Counting)
    }
}

impl fmt::Display for Work {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Work::Reading => f.write_str("reading"),
            Work::Checking => f.write_str("checking"),
            Work::Counting => f.write_str("counting uses in"),
            Work::Searching => f.write_str("searching"),
            Work::Answering(request) => write!(f, "answering {request} in"),
        }
    }
}

/// How long one pass over a file may take before it is named.
fn limit() -> Duration {
    static T: OnceLock<Duration> = OnceLock::new();
    *T.get_or_init(|| Duration::from_secs(Instrument::StallWarnSeconds.number().unwrap_or(5)))
}

/// Where a pass was found each time it was looked at.
#[derive(Clone, Default)]
struct Samples {
    looks: u32,
    elsewhere: HashMap<PathBuf, u32>,
    /// The part of the work under way, where it names its parts.
    parts: HashMap<&'static str, u32>,
    /// What it asked most often. Not said of work that adds up: its
    /// passes' largest are not the sum's largest.
    calls: tally::Most,
}

impl Samples {
    fn note(&mut self, own: &Path, at: &Path, doing: Option<&'static str>) {
        self.looks += 1;
        if let Some(part) = doing {
            *self.parts.entry(part).or_default() += 1;
        }
        if at == own {
            return;
        }
        match self.elsewhere.get_mut(at) {
            Some(n) => *n += 1,
            None => drop(self.elsewhere.insert(at.to_path_buf(), 1)),
        }
    }

    /// The largest shares of the looks, as percentages.
    fn shares<'s, K: Ord>(&self, of: &'s HashMap<K, u32>) -> Vec<(u32, &'s K)> {
        let mut all: Vec<_> = of.iter().map(|(k, n)| (n * 100 / self.looks.max(1), k)).filter(|(share, _)| *share >= LEAST_SHARE).collect();
        all.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        all.truncate(NAMED);
        all
    }

    fn append(&mut self, more: Samples) {
        self.looks += more.looks;
        for (path, n) in more.elsewhere {
            *self.elsewhere.entry(path).or_default() += n;
        }
        for (part, n) in more.parts {
            *self.parts.entry(part).or_default() += n;
        }
    }
}

/// `: 40% in a.pm, 12% in b.pm; 80% on input.derefs; 9 calls asked: …`,
/// each part only when
/// there is something to name.
impl fmt::Display for Samples {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let files = self.shares(&self.elsewhere);
        for (i, (share, path)) in files.iter().enumerate() {
            write!(f, "{}{share}% in {}", if i == 0 { ": " } else { ", " }, path.display())?;
        }
        for (i, (share, part)) in self.shares(&self.parts).iter().enumerate() {
            let lead = match (i, files.is_empty()) {
                (0, true) => ": ",
                (0, false) => "; ",
                _ => ", ",
            };
            write!(f, "{lead}{share}% on {part}")?;
        }
        if !self.calls.named.is_empty() {
            write!(f, "; {}", self.calls)?;
        }
        Ok(())
    }
}

struct Open {
    work: Work,
    path: PathBuf,
    since: Instant,
    warn_at: Duration,
    samples: Samples,
    /// The other file a question of this pass is reading.
    asking: Option<PathBuf>,
    /// The part of the work under way.
    doing: Option<&'static str>,
    /// Its thread's [`ASKED`], which the watcher sets.
    asked: Arc<AtomicBool>,
}

thread_local! {
    /// The watcher wants to know where this thread is, and it has not said
    /// (`answer`): what the thread looks at, so that no work takes a lock.
    static ASKED: Arc<AtomicBool> = Arc::default();
}

/// Whether this thread was asked where it is and has not said.
#[inline]
pub fn asked() -> bool {
    ASKED.with(|a| a.load(Ordering::Relaxed))
}

/// Print where this thread is. `None`: it can't say just now, and is still
/// asked.
pub fn answer(place: impl FnOnce(&Path) -> Option<Vec<String>>) {
    let path = WORKER.with(|w| lock(w).0.last().map(|open| open.path.clone()));
    let Some(lines) = path.as_ref().map_or(Some(Vec::new()), |path| place(path)) else { return };
    ASKED.with(|a| a.store(false, Ordering::Relaxed));
    if let Some(text) = path.and_then(|path| answered(&path, &lines)) {
        eprintln!("{text}");
    }
}

/// `lines` under the file they are about, as one text: threads print at once.
fn answered(path: &Path, lines: &[String]) -> Option<String> {
    (!lines.is_empty()).then(|| format!("[slow] {} is working out:\n  {}", path.display(), lines.join("\n  ")))
}

/// One thread's open passes, the innermost last.
#[derive(Default)]
struct Worker(Vec<Open>);

impl Worker {
    /// Look at every open pass at `now`; the lines to print.
    fn look(&mut self, now: Instant) -> Vec<String> {
        let Some(last) = self.0.last() else { return Vec::new() };
        let at = last.asking.clone().unwrap_or_else(|| last.path.clone());
        let (mut lines, mut due) = (Vec::new(), false);
        for pass in &mut self.0 {
            pass.samples.note(&pass.path, &at, pass.doing);
            let held = now.saturating_duration_since(pass.since);
            if held >= pass.warn_at {
                lines.push(format!("[slow] {}s and still {} {}{}", held.as_secs(), pass.work, pass.path.display(), pass.samples));
                // Doubling, so an hour on one file is a handful of lines.
                pass.warn_at = held * 2;
                due = true;
            }
        }
        // The thread itself knows where it is: it says so once it looks.
        if let Some(last) = self.0.last().filter(|_| due) {
            last.asked.store(true, Ordering::Relaxed);
        }
        lines
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Every thread that has worked on a file.
fn workers() -> &'static Mutex<Vec<Arc<Mutex<Worker>>>> {
    static W: OnceLock<Mutex<Vec<Arc<Mutex<Worker>>>>> = OnceLock::new();
    W.get_or_init(Default::default)
}

thread_local! {
    static WORKER: Arc<Mutex<Worker>> = {
        let worker = Arc::<Mutex<Worker>>::default();
        lock(workers()).push(Arc::clone(&worker));
        worker
    };
}

/// Passes open in the process. The watcher sleeps while there are none, so
/// an idle editor server is not woken.
static OPEN: Mutex<usize> = Mutex::new(0);
static OPENED: Condvar = Condvar::new();

fn watch() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        // No threads on this host: the list at the end still names files.
        let _ = std::thread::Builder::new().name("slow-files".into()).spawn(|| loop {
            drop(OPENED.wait_while(lock(&OPEN), |open| *open == 0).unwrap_or_else(|e| e.into_inner()));
            std::thread::sleep(TICK);
            let now = Instant::now();
            // Taken out first: a thread starting its first pass must not wait
            // for the others to be looked at.
            let all = {
                let mut all = lock(workers());
                all.retain(|w| Arc::strong_count(w) > 1);
                all.clone()
            };
            for worker in all {
                let lines = lock(&worker).look(now);
                for line in lines {
                    eprintln!("{line}");
                }
            }
        });
    });
}

/// A pass over one file, from here to drop.
#[must_use]
pub struct Pass {
    /// Ends after `drop` has read it.
    _tally: tally::Counting,
}

/// `None` when the innermost open pass is over the same file: one clock runs,
/// from the outer start.
pub fn pass(work: Work, path: &Path) -> Option<Pass> {
    WORKER.with(|w| {
        let mut w = lock(w);
        if w.0.last().is_some_and(|open| open.path == path) {
            return None;
        }
        w.0.push(Open {
            work,
            path: path.to_path_buf(),
            since: Instant::now(),
            warn_at: limit(),
            samples: Samples::default(),
            asking: None,
            doing: None,
            asked: ASKED.with(Arc::clone),
        });
        Some(())
    })?;
    watch();
    let mut open = lock(&OPEN);
    *open += 1;
    if *open == 1 {
        OPENED.notify_one();
    }
    Some(Pass { _tally: tally::counting() })
}

impl Drop for Pass {
    fn drop(&mut self) {
        *lock(&OPEN) -= 1;
        let done = WORKER.with(|w| lock(w).0.pop());
        // Asked of the pass that ends here, not of the next one.
        ASKED.with(|a| a.store(false, Ordering::Relaxed));
        if let Some(mut done) = done {
            let took = done.since.elapsed();
            if took >= limit() || done.work.adds_up() {
                if !done.work.adds_up() {
                    done.samples.calls = tally::most(NAMED);
                }
                lock(slow()).add(done.work, done.path, took, done.samples);
            }
        }
    }
}

/// A question that reads `path`, asked by the pass open here, until drop.
#[must_use]
pub struct Asking(Option<PathBuf>);

pub fn asking(path: &Path) -> Asking {
    Asking(WORKER.with(|w| lock(w).0.last_mut().and_then(|open| open.asking.replace(path.to_path_buf()))))
}

impl Drop for Asking {
    fn drop(&mut self) {
        let outer = self.0.take();
        WORKER.with(|w| {
            if let Some(open) = lock(w).0.last_mut() {
                open.asking = outer;
            }
        });
    }
}

/// The part of its work the pass open here is on, until drop.
#[must_use]
pub struct Doing(Option<&'static str>);

pub fn doing(part: &'static str) -> Doing {
    Doing(WORKER.with(|w| lock(w).0.last_mut().and_then(|open| open.doing.replace(part))))
}

impl Drop for Doing {
    fn drop(&mut self) {
        WORKER.with(|w| {
            if let Some(open) = lock(w).0.last_mut() {
                open.doing = self.0;
            }
        });
    }
}

struct Took {
    /// The longest pass, or all of them for work that adds up.
    time: Duration,
    samples: Samples,
    passes: u32,
}

/// The passes that ran past the limit, and every pass of work that adds up,
/// by file.
#[derive(Default)]
struct Slow(HashMap<(Work, PathBuf), Took>);

impl Slow {
    fn add(&mut self, work: Work, path: PathBuf, took: Duration, samples: Samples) {
        let adds_up = work.adds_up();
        match self.0.entry((work, path)) {
            std::collections::hash_map::Entry::Vacant(e) => drop(e.insert(Took { time: took, samples, passes: 1 })),
            std::collections::hash_map::Entry::Occupied(mut e) => {
                let seen = e.get_mut();
                seen.passes += 1;
                if adds_up {
                    seen.time += took;
                    seen.samples.append(samples);
                } else if took > seen.time {
                    (seen.time, seen.samples) = (took, samples);
                }
            }
        }
    }

    /// The files whose time reached `limit`, slowest first.
    fn report(&self, limit: Duration) -> Vec<String> {
        let mut all: Vec<_> = self.0.iter().filter(|(_, t)| t.time >= limit).collect();
        all.sort_by(|((_, a), x), ((_, b), y)| y.time.cmp(&x.time).then(a.cmp(b)));
        let mut lines = Vec::new();
        if !all.is_empty() {
            lines.push("Slow files:".to_string());
        }
        for ((work, path), t) in all.iter().take(LISTED) {
            let again = match t.passes {
                1 => String::new(),
                n if work.adds_up() => format!(" ({n} symbols)"),
                n => format!(" ({n} times, this the longest)"),
            };
            lines.push(format!("  {:.1}s {work} {}{again}{}", t.time.as_secs_f64(), path.display(), t.samples));
        }
        if all.len() > LISTED {
            lines.push(format!("  and {} more", all.len() - LISTED));
        }
        lines
    }
}

fn slow() -> &'static Mutex<Slow> {
    static S: OnceLock<Mutex<Slow>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// The slowest files of the run, on stderr. Every exit prints it
/// (`ghost_stats::emit_all`).
pub fn report() {
    for line in lock(slow()).report(limit()) {
        eprintln!("{line}");
    }
}

#[cfg(test)]
#[path = "slow_files_tests.rs"]
mod tests;
