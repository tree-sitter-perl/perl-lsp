//! Where a thread is in work that takes long, told only when it is asked.
//!
//! Whoever does the work keeps a record of it that [`Tells`], registered for
//! as long as it works. The slow-file watcher asks a thread that has been on
//! one file too long; the thread finds the ask at the next piece of work it
//! charges for, and writes down where it is. Work nobody asks about costs one
//! load of a flag at each charge.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Something that knows where the work it is part of stands. Each answer is
/// `None` while what it reads is being written: the thread is asked again.
pub trait Tells {
    /// What is open, the innermost first.
    fn steps(&self) -> Option<Vec<Step>>;
    /// What the work does over and over on its own answer, if anything
    /// (`most_on_itself`). Asked of the innermost work alone.
    fn on_itself(&self) -> Option<Option<String>>;
}

/// One thing that is open: `what` it is, where it is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub what: Option<String>,
    pub row: Option<usize>,
    pub file: Option<PathBuf>,
}

thread_local! {
    /// The work open on this thread, the innermost last.
    static OPEN: RefCell<Vec<Rc<dyn Tells>>> = const { RefCell::new(Vec::new()) };
}

/// Work that can be asked where it is, until drop.
#[must_use]
pub struct Told(Rc<dyn Tells>);

pub fn tells(work: Rc<dyn Tells>) -> Told {
    OPEN.with(|o| o.borrow_mut().push(Rc::clone(&work)));
    Told(work)
}

impl Drop for Told {
    fn drop(&mut self) {
        let _ = OPEN.try_with(|o| {
            let mut o = o.borrow_mut();
            if let Some(at) = o.iter().rposition(|w| Rc::ptr_eq(w, &self.0)) {
                o.remove(at);
            }
        });
    }
}

/// Callables named with how often each was asked.
const MOST: usize = 5;

/// Say where this thread is if it was asked. `within` says what the piece of
/// work under way does over and over on its own answer, where the one who
/// charges for it knows.
#[inline]
pub fn tell_if_asked(within: impl FnOnce() -> Option<String>) {
    if super::slow_files::asked() {
        super::slow_files::answer(|path| {
            let open = OPEN.with(|o| o.borrow().clone());
            let mut steps = Vec::new();
            for work in open.iter().rev() {
                steps.extend(work.steps()?);
            }
            let mut lines = written(&steps, path);
            if let Some(innermost) = open.last() {
                lines.extend(innermost.on_itself()?);
            }
            lines.extend(within());
            let most = super::tally::most(MOST);
            if !most.named.is_empty() {
                lines.push(format!("So far, {most}"));
            }
            Some(lines)
        });
    }
}

/// `steps` as lines, for a reader who knows they are about `path`: a file is
/// named beside a line that is in another than the one before.
fn written(steps: &[Step], path: &Path) -> Vec<String> {
    /// The innermost ones say what is slow, the outermost who wants it.
    const INNERMOST: usize = 8;
    const OUTERMOST: usize = 2;
    let mut lines: Vec<(Option<&PathBuf>, String)> = Vec::new();
    let mut last: Option<(Option<&PathBuf>, usize)> = None;
    for step in steps {
        let at = step.row.map(|row| (step.file.as_ref(), row));
        let on = step.row.map(|row| format!("line {}", row + 1));
        let line = match (&step.what, on) {
            // An expression says no more than the line does, which the step
            // before it has said.
            (None, _) if at.is_none() || at == last => continue,
            (Some(what), Some(on)) => format!("{what}, {on}"),
            (Some(what), None) => what.clone(),
            (None, Some(on)) => on,
            (None, None) => continue,
        };
        last = at.or(last);
        if lines.last().is_none_or(|(_, l)| *l != line) {
            lines.push((step.file.as_ref().filter(|_| step.row.is_some()), line));
        }
    }
    let left_out = lines.len().saturating_sub(INNERMOST + OUTERMOST);
    let mut text = Vec::new();
    let mut in_file = path;
    for (n, (file, line)) in lines.into_iter().enumerate() {
        if left_out > 1 && (INNERMOST..INNERMOST + left_out).contains(&n) {
            if n == INNERMOST {
                text.push(format!("({left_out} more)"));
            }
            continue;
        }
        match file {
            Some(file) if file != in_file => {
                in_file = file;
                text.push(format!("{line} of {}", file.display()));
            }
            _ => text.push(line),
        }
    }
    text
}

/// One operation done on what it gave before, over and over.
#[derive(Debug, PartialEq, Eq)]
pub struct OnItself {
    /// How many of them stand one on the other.
    pub deep: usize,
    /// One turn: the last of them, then what each was made from, down to the
    /// one of them before it, which is left out.
    pub turn: Vec<u32>,
}

/// Deeper than any check that ends has been seen to go: 28, over the slowest
/// files known (Perl::Tidy's tokenizer, Math::BigFloat). The slowest hang
/// known (RT's Crypt.pm) is 70 deep after 3 seconds.
const ENDS_BY: usize = 40;

impl OnItself {
    /// What a person reads of it, with what `said` of each part of a turn.
    /// `None` where it is no deeper than checks that end go.
    pub fn said(&self, said: impl Fn(u32) -> Option<String>) -> Option<String> {
        const NAMED: usize = 5;
        if self.deep <= ENDS_BY {
            return None;
        }
        let mut turn: Vec<String> = Vec::new();
        for part in self.turn.iter().filter_map(|p| said(*p)) {
            if turn.len() < NAMED && !turn.contains(&part) {
                turn.push(part);
            }
        }
        let round = match turn.is_empty() {
            true => String::new(),
            false => format!(" Each round: {}.", turn.join(", then ")),
        };
        Some(format!("May never end: {} rounds of one loop so far, each on the answer of the one before.{round}", self.deep))
    }
}

/// The operation that stands on itself the most times among `made`, each
/// thing made with what it is (`what`, `None` for one that is no operation)
/// and those it was made from (`from`), in the order they were made. What one
/// takes from a later one is not followed.
///
/// A system that ends names each place of the source a few times. One that
/// does not names one place from its own last answer without end, so how deep
/// that goes tells the two apart. How many there are does not: a large file
/// reads one key in many places.
pub fn most_on_itself<S: Hash + Eq + Clone>(made: impl Iterator<Item = u32> + Clone, what: impl Fn(u32) -> Option<S>, from: impl Fn(u32) -> Vec<u32>) -> Option<OnItself> {
    /// Operations followed: the commonest ones, since one that stands on
    /// itself many times is there many times.
    const FOLLOWED: usize = 4;
    let mut count: HashMap<S, (usize, u32)> = HashMap::new();
    for m in made.clone() {
        if let Some(s) = what(m) {
            count.entry(s).or_insert((0, m)).0 += 1;
        }
    }
    let mut most: Vec<(S, (usize, u32))> = count.into_iter().collect();
    most.sort_by_key(|(_, (times, first))| (std::cmp::Reverse(*times), *first));
    most.truncate(FOLLOWED);
    let mut best: Option<OnItself> = None;
    for (s, _) in most {
        // How deep each stands, and the deepest it was made from.
        let mut deep: HashMap<u32, (usize, Option<u32>)> = HashMap::new();
        let mut last: Option<(usize, u32)> = None;
        for m in made.clone() {
            let below = from(m).into_iter().filter_map(|f| Some((deep.get(&f)?.0, f))).max_by_key(|(d, _)| *d);
            let here = below.map_or(0, |(d, _)| d) + usize::from(what(m).as_ref() == Some(&s));
            if here > 0 {
                deep.insert(m, (here, below.map(|(_, f)| f)));
                if last.is_none_or(|(d, _)| here > d) {
                    last = Some((here, m));
                }
            }
        }
        let Some((times, last)) = last.filter(|(d, _)| best.as_ref().is_none_or(|b| *d > b.deep)) else { continue };
        let mut turn = vec![last];
        let mut at = last;
        while let Some(below) = deep.get(&at).and_then(|(_, f)| *f).filter(|f| what(*f).as_ref() != Some(&s)) {
            turn.push(below);
            at = below;
        }
        best = Some(OnItself { deep: times, turn });
    }
    best
}

#[cfg(test)]
#[path = "where_now_tests.rs"]
mod tests;
