//! A resolver batch's reads and parses, run ahead of its landings in the
//! global Rayon pool. Only the parse moves: the landings stay on the
//! resolver thread, each taking its file from here or parsing it itself. They
//! go in ask order, except that what a reader is blocked on goes first
//! (`Prepared::next`); what lands for an ask is the serial landing's
//! whichever parse finishes first.

use super::*;
use crate::build::dependency_map::{Ask, DependencyMap};
use crate::build::language_driver::LanguageDriver;
use crate::util::canonical_path::CanonicalPath;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Condvar, Mutex};

/// The parses a batch runs ahead of its landing cursor.
///
/// Whole analyses wait here until their landing persists and strips them,
/// so the wait is a derived-copy holding area and is byte-capped: a parse
/// is started only while the finished-but-unlanded analyses weigh less
/// than the cap (`cache_policy::prepare_ahead_cap`) and fewer parses than
/// the pool has workers are running. A full budget pauses the parse-ahead
/// until a landing takes a file; nothing is dropped. The cap bounds what
/// waits, so the peak is the cap plus the analyses still being built, one
/// per worker at most.
#[derive(Default)]
pub(crate) struct Prepared {
    /// Not started yet, in the order the landings will ask for them.
    queue: VecDeque<Job>,
    /// Started and not yet taken.
    started: HashSet<CanonicalPath>,
    /// What readers are blocked on and has not landed, in the order they
    /// came, with the files each parses.
    waited: VecDeque<(Ask, Vec<CanonicalPath>)>,
    /// The place in the batch of the ask each job is for.
    order: HashMap<CanonicalPath, usize>,
    shared: Arc<Ahead>,
    cap: usize,
    workers: usize,
    source: Option<Source>,
}

struct Job {
    label: String,
    path: CanonicalPath,
}

/// What a worker reads and parses with.
#[derive(Clone)]
struct Source {
    driver: &'static dyn LanguageDriver,
    db_path: Option<std::path::PathBuf>,
    reader: Arc<module_cache::RetainedReader>,
}

#[derive(Default)]
struct Ahead {
    state: Mutex<AheadState>,
    finished: Condvar,
}

#[derive(Default)]
struct AheadState {
    /// Finished parses waiting for their landing, with their heap estimate.
    done: HashMap<CanonicalPath, (Option<Arc<CachedModule>>, usize)>,
    held: usize,
    peak: usize,
    running: usize,
}

/// The largest `held` any batch reached, for the ghost report: each batch
/// adds only what it raised the maximum by, so the counter reads as a max.
static HELD_PEAK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl Prepared {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The jobs not yet started and the parses not yet taken.
    #[cfg(test)]
    pub(crate) fn outstanding(&self) -> usize {
        self.queue.len() + self.started.len()
    }

    /// What to land next while `batch` is under way: what a reader is blocked
    /// on as soon as its files are parsed, the batch's next until then. So a
    /// reader waits for its own module and at most one landing, and the
    /// landings go on while the pool parses it.
    pub(crate) fn next(
        &mut self,
        core: &IndexCore,
        map: &DependencyMap,
        batch: &mut impl Iterator<Item = (usize, Ask)>,
    ) -> Option<Ask> {
        for ask in core.queue.waited() {
            let jobs = jobs_of(core, map, &ask);
            self.waited.push_back((ask, jobs.iter().map(|j| j.path.clone()).collect()));
            jobs.into_iter().for_each(|job| self.parse_now(job));
        }
        let ready = self.waited.iter().position(|(_, files)| files.iter().all(|f| self.is_parsed(f)));
        if let Some((ask, _)) = ready.and_then(|i| self.waited.remove(i)) {
            return Some(ask);
        }
        if let Some((at, ask)) = batch.next() {
            self.reached(at);
            return Some(ask);
        }
        self.waited.pop_front().map(|(ask, _)| ask)
    }

    /// Whether taking `path` waits for nothing.
    fn is_parsed(&self, path: &CanonicalPath) -> bool {
        !self.started.contains(path) || self.shared.state.lock().unwrap().done.contains_key(path)
    }

    /// Parse `job` ahead of the jobs before it, whatever the budget holds: a
    /// reader is blocked on it. A batch with no parse-ahead leaves it to its
    /// landing.
    fn parse_now(&mut self, job: Job) {
        if self.source.is_some() && !self.started.contains(&job.path) {
            self.queue.retain(|j| j.path != job.path);
            self.start(job);
        }
    }

    /// Block until every job is parsed.
    #[cfg(test)]
    pub(crate) fn settle(&mut self) {
        while !self.queue.is_empty() || self.shared.state.lock().unwrap().running > 0 {
            self.start_more();
            let st = self.shared.state.lock().unwrap();
            drop(self.shared.finished.wait_while(st, |st| st.running > 0).unwrap());
        }
    }

    /// The parse of `path` if this batch prepared it, waiting for it if it
    /// is still running; `None` for a file the caller parses itself. A job
    /// the parse-ahead has not reached is the caller's too: it is wanted now,
    /// and the pool would only get to it later. Any job may be taken, not
    /// only the batch's next: a reader's ask lands out of turn, and the
    /// parses it passed over keep waiting for theirs.
    pub(crate) fn take(&mut self, path: &CanonicalPath) -> Option<Option<Arc<CachedModule>>> {
        if let Some(i) = self.queue.iter().position(|j| &j.path == path) {
            self.queue.remove(i);
            self.order.remove(path);
            self.start_more();
            return None;
        }
        if !self.started.remove(path) {
            return None;
        }
        self.order.remove(path);
        let done = crate::util::ghost_stats::timed("resolver.prepare_wait", || {
            let mut st = self.shared.state.lock().unwrap();
            loop {
                if let Some((done, bytes)) = st.done.remove(path) {
                    st.held -= bytes;
                    return done;
                }
                st = self.shared.finished.wait(st).unwrap();
            }
        });
        self.start_more();
        Some(done)
    }

    /// The batch is at its ask `cursor`: the finished parses of the asks
    /// before it that no landing took (an ask settled first, a file another
    /// name landed) are asked for no more, and each would hold budget the
    /// jobs ahead need.
    fn reached(&mut self, cursor: usize) {
        let behind: Vec<CanonicalPath> =
            self.order.iter().filter(|(_, &i)| i < cursor).map(|(p, _)| p.clone()).collect();
        if behind.is_empty() {
            return;
        }
        let mut st = self.shared.state.lock().unwrap();
        for path in behind {
            if let Some((_, bytes)) = st.done.remove(&path) {
                st.held -= bytes;
                self.started.remove(&path);
                self.order.remove(&path);
                crate::util::ghost_stats::count("resolver.prepare_released");
            }
        }
        drop(st);
        self.start_more();
    }

    fn start_more(&mut self) {
        while self.source.is_some() {
            {
                let st = self.shared.state.lock().unwrap();
                if st.running >= self.workers || self.queue.is_empty() {
                    return;
                }
                if st.held >= self.cap {
                    crate::util::ghost_stats::count("resolver.prepare_paused");
                    return;
                }
            }
            let job = self.queue.pop_front().expect("checked non-empty");
            self.start(job);
        }
    }

    fn start(&mut self, job: Job) {
        let Some(source) = self.source.clone() else { return };
        self.started.insert(job.path.clone());
        self.shared.state.lock().unwrap().running += 1;
        let shared = Arc::clone(&self.shared);
        parse_pool().spawn(move || {
            let done = crate::util::ghost_stats::timed("resolver.prepare", || source.parse(&job));
            let bytes = done.as_ref().map_or(0, |m| m.analysis.heap_estimate().total());
            let mut st = shared.state.lock().unwrap();
            st.running -= 1;
            st.held += bytes;
            st.peak = st.peak.max(st.held);
            st.done.insert(job.path, (done, bytes));
            shared.finished.notify_all();
        });
    }
}

impl Source {
    fn parse(&self, job: &Job) -> Option<Arc<CachedModule>> {
        let mut parse = Parse::of(self.driver);
        let open = || self.db_path.as_deref().and_then(|p| module_cache::open_reader_retrying(p).ok());
        match self.db_path {
            Some(_) => self
                .reader
                .with(open, |conn| parse_one_provider(&job.label, job.path.clone(), &mut parse, Some(conn)))
                .unwrap_or_else(|| parse_one_provider(&job.label, job.path.clone(), &mut parse, None)),
            None => parse_one_provider(&job.label, job.path.clone(), &mut parse, None),
        }
    }
}

impl Drop for Prepared {
    /// A parse still running belongs to a job no landing took; it is
    /// waited out so its analysis is freed with the batch, not beside the
    /// next one.
    fn drop(&mut self) {
        let mut st = self.shared.state.lock().unwrap();
        while st.running > 0 {
            st = self.shared.finished.wait(st).unwrap();
        }
        let peak = st.peak;
        drop(st);
        if self.source.is_some() {
            crate::util::ghost_stats::timed("resolver.prepare_trim", release_freed_heap);
        }
        let prev = HELD_PEAK.fetch_max(peak, std::sync::atomic::Ordering::Relaxed);
        if peak > prev {
            crate::util::ghost_stats::count_by("resolver.prepare_held_peak_kib", ((peak - prev) / 1024) as u64);
        }
    }
}

/// The batch's analyses were built on the pool's threads and freed on this
/// one once landed, and glibc keeps each worker arena's freed pages
/// resident: on laravel-app that held 30 MB over the serial landing's peak,
/// against under 10 MB of analyses ever waiting at once. Handing them back
/// after the batch returns the peak to the serial landing's.
fn release_freed_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: `malloc_trim` only returns free memory to the kernel.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// The parse-ahead's own threads. Readers of a one-shot run wait for
/// landings on the global pool's workers (`ModuleIndex::get_cached`); a
/// parse queued behind them there would never run.
pub(super) fn parse_pool() -> &'static rayon::ThreadPool {
    static POOL: std::sync::OnceLock<rayon::ThreadPool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .thread_name(|i| format!("parse-ahead-{i}"))
            .build()
            .expect("failed to build the parse-ahead pool")
    })
}

/// The files landing `ask` parses: those the tier does not hold yet.
fn jobs_of(core: &IndexCore, map: &DependencyMap, ask: &Ask) -> Vec<Job> {
    let mut jobs: Vec<Job> = Vec::new();
    for landing in landings_of(core, map, ask) {
        match landing {
            Ask::Free(_) => unreachable!("a free name lands a file"),
            Ask::File(path) => jobs.push(Job { label: path.to_string_lossy().into_owned(), path }),
            Ask::Name(label) if core.project_answers(&label) => {}
            Ask::Name(label) => {
                jobs.extend(located_as(map, &label).into_iter().map(|path| Job { label: label.clone(), path }))
            }
        }
    }
    jobs.retain(|j| core.records.role_of(&j.path).is_none());
    jobs
}

/// Start the parse-ahead for every file the batch's unsettled asks would
/// parse. A held file is left to its
/// landing (a restamp, or a re-parse if it changed), and a batch of one
/// file is parsed where it lands.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_batch(
    core: &IndexCore,
    map: &DependencyMap,
    map_gen: u64,
    batch: &[Ask],
    driver: &'static dyn LanguageDriver,
    db_path: Option<&std::path::Path>,
    reader: &Arc<module_cache::RetainedReader>,
    stock_cap: usize,
) -> Prepared {
    let mut queue: VecDeque<Job> = VecDeque::new();
    let mut order: HashMap<CanonicalPath, usize> = HashMap::new();
    for (at, ask) in batch.iter().enumerate() {
        if core.asked.get(ask).is_some_and(|e| e.0 == map_gen) {
            continue;
        }
        for job in jobs_of(core, map, ask) {
            if !order.contains_key(&job.path) {
                order.insert(job.path.clone(), at);
                queue.push_back(job);
            }
        }
    }
    if queue.len() < 2 {
        return Prepared::new();
    }
    crate::util::ghost_stats::count_by("resolver.prepared", queue.len() as u64);
    let workers = parse_pool().current_num_threads();
    let source_bytes: u64 = queue.iter().filter_map(|j| std::fs::metadata(&j.path).ok()).map(|m| m.len()).sum();
    let mut prepared = Prepared::new();
    prepared.order = order;
    prepared.cap = crate::index::cache_policy::prepare_ahead_cap(workers, source_bytes, queue.len(), stock_cap);
    prepared.queue = queue;
    prepared.workers = workers;
    prepared.source = Some(Source { driver, db_path: db_path.map(|p| p.to_path_buf()), reader: Arc::clone(reader) });
    prepared.start_more();
    prepared
}
