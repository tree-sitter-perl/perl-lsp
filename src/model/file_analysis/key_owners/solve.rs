//! Key-owner questions answered together (`docs/adr/structural-shapes.md`,
//! §Whose keys a held value carries): each is read once into an equation
//! over the others, and owners move between the answers until none has more
//! to give. A question a value leads back to is the same unknown again, so a
//! cycle costs what its members cost and no path is walked.
//!
//! An owner lands in an answer at a round, one past the latest round of what
//! it was derived from. A question reads another's owners as of the round
//! before, so what each round finds rests on the equations alone, never on
//! which question was asked first or what an earlier one left in the memo.

use super::*;
use crate::model::witnesses::{QueryMap, RefIdx, ReadPoint};
use std::collections::BTreeSet;
use std::sync::Arc;

/// How many owners a reader is handed: a value wider than that is more than
/// a rename can be read against. The group that holds the value is always
/// among them.
const OWNER_CAP: usize = 4;

/// How many owners an answer finds before it stops, its group aside. A slot
/// written from its own level (`$n->{next} = $n->{next}{next}`) holds a level
/// more each round, without end, and this is where it stops. It is well past
/// `OWNER_CAP`, so where a value's keys came from is found before a reader's
/// share is taken.
const FOUND_CAP: usize = 16;

/// How many rounds an owner is followed. Each step of a chain of calls,
/// variables and levels is a round, so only a chain this long is cut.
const LAST_ROUND: u32 = 512;

/// Which analysis a question is put to.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum AskedOf {
    /// The asking analysis, named by its content rather than a path: two
    /// copies of one file (a clone being enriched, an overlay) share a path
    /// and differ in what they answer.
    This(Content),
    /// The file at this path, as the index holds it.
    File(CanonicalPath),
}

/// A key-owner question: the answer memo holds its answer for every reader
/// of one request (`docs/adr/answer-memo.md`).
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct KeyOwnersQuestion {
    of: AskedOf,
    ask: Ask,
}

/// Whose keys are these, within one analysis.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Ask {
    /// The key at this ref.
    Key(RefIdx),
    /// The keys of the hash the expression at `value` yields, held by `holder`.
    Value { value: Span, holder: Vec<HashKeyOwner> },
    /// The keys the variable at `place` holds at `read`.
    Variable { place: Box<Place>, read: ReadPoint },
    /// The keys of what the sub returns.
    Returned(SymbolId),
    /// The keys of the values stored under `key` in `owner`'s hashes.
    Held { owner: HashKeyOwner, key: String },
    /// `Held`, over the writes of the one analysis asked.
    Written { owner: HashKeyOwner, key: String },
}

/// One way owners reach an answer.
pub(super) enum Term {
    Owner(HashKeyOwner),
    /// All of another answer's owners.
    Of(KeyOwnersQuestion),
    /// What is stored under `key` in the hashes of each owner of `of`.
    Under { of: Ask, key: String },
    /// The values the asked file writes under `key` in `owner`'s hashes,
    /// each held one level below `owner` (`KeyWrites`).
    Stored { owner: HashKeyOwner, key: String },
}

/// How a file knows whose hash a value is written in.
pub(super) enum WrittenAt {
    /// The key's declaration states it.
    Declared(HashKeyOwner),
    /// Whoever the key at this ref turns out to belong to.
    Key(RefIdx),
}

/// A question as its file reads it: the terms in the order their owners are
/// listed, and the group that holds the value, which closes the set.
#[derive(Default)]
pub(super) struct Equation {
    pub(super) terms: Vec<Term>,
    pub(super) group: Vec<HashKeyOwner>,
}

impl Equation {
    pub(super) fn stated(owner: HashKeyOwner) -> Self {
        Equation::terms(vec![Term::Owner(owner)])
    }

    pub(super) fn terms(terms: Vec<Term>) -> Self {
        Equation { terms, group: Vec::new() }
    }
}

/// What reading an equation knows of the asker, and the files it names.
pub(super) struct Asking<'q> {
    pub(super) index: Option<&'q dyn CrossFileLookup>,
    of: AskedOf,
    files: Vec<Arc<CachedModule>>,
}

impl Asking<'_> {
    /// `ask`, put to the analysis being read.
    pub(super) fn here(&self, ask: Ask) -> Term {
        Term::Of(KeyOwnersQuestion { of: self.of.clone(), ask })
    }

    /// `ask`, put to `module`'s file.
    pub(super) fn of_file(&mut self, module: &Arc<CachedModule>, ask: Ask) -> Term {
        self.files.push(Arc::clone(module));
        Term::Of(KeyOwnersQuestion { of: AskedOf::File(module.path.clone()), ask })
    }
}

/// Where an owner stands in its answer: by the term it came through, then by
/// where it stood in what that term reads. The group's come last, so the
/// order is held first, holder last at every depth.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    term: usize,
    /// For a level, the owner it hangs from.
    base: Option<Arc<Rank>>,
    from: Option<Arc<Rank>>,
}

/// One owner in an answer.
#[derive(Clone)]
struct Found {
    owner: HashKeyOwner,
    home: Option<CanonicalPath>,
    round: u32,
    rank: Arc<Rank>,
    /// It is the group that holds the value, which closes the set.
    closes: bool,
    role: OwnerRole,
}

/// A settled answer, each owner with the round it landed in: a later
/// question reads it round by round as it would a fresh one.
pub(crate) struct KeyOwnersEntry {
    found: Vec<Found>,
}

impl KeyOwnersEntry {
    /// How many owners it holds, for the memo's byte cap.
    pub(crate) fn weight(&self) -> usize {
        self.found.len()
    }
}

struct Unknown {
    /// `None` for the asker's own equation, which nothing else names.
    question: Option<KeyOwnersQuestion>,
    equation: Equation,
    found: Vec<Found>,
    /// Who reads it, and from which round.
    readers: QueryMap<usize, u32>,
    /// The writes this key is the site of (`KeyWrites`, a place in `values`).
    written_at: Option<(usize, usize)>,
    /// What its terms read when it was last read: every answer they reach,
    /// once nothing grows.
    routes: Vec<Route>,
    settled: bool,
}

/// Every value one file writes under one key name, by whose hash it is
/// written in: the owners of a written key are answers themselves, so a
/// value is listed under each as it lands. One list per name serves every
/// owner asked about, so a name written N times is read once, not N times.
#[derive(Default)]
struct KeyWrites {
    values: Vec<Span>,
    /// The values (by place in `values`) under each owner that finds them
    /// (`HashKeyOwner::found_by`), and the round each was known.
    under: QueryMap<HashKeyOwner, Vec<(usize, u32)>>,
    /// Who reads the values of an owner, and from which round.
    readers: QueryMap<HashKeyOwner, Vec<(usize, u32)>>,
}

/// Where a term's owners are read: an answer, and the owner of another it
/// hangs from.
enum Route {
    Stated { term: usize },
    Answer { term: usize, base: Option<Arc<Rank>>, of: usize },
}

struct Solver<'q> {
    here: &'q FileAnalysis,
    of: AskedOf,
    index: Option<&'q dyn CrossFileLookup>,
    /// What earlier solves of the request settled, and where this one files.
    filing: Option<crate::model::witnesses::KeyOwnersFiling>,
    unknowns: Vec<Unknown>,
    named: QueryMap<KeyOwnersQuestion, usize>,
    writes: Vec<KeyWrites>,
    writes_named: QueryMap<(AskedOf, String), usize>,
    files: QueryMap<CanonicalPath, (Arc<CachedModule>, Option<Arc<FileAnalysis>>)>,
    /// The unknowns to read again, by the round they are read at.
    due: BTreeSet<(u32, usize)>,
}

/// The owners `ask` answers for `here`.
pub(super) fn ask(here: &FileAnalysis, index: Option<&dyn CrossFileLookup>, ask: Ask) -> KeyOwners {
    let question = KeyOwnersQuestion { of: AskedOf::This(here.content()), ask };
    solved(here, index, |s| s.unknown(&question).0)
}

/// The owners of an equation only the asker has.
pub(super) fn read(here: &FileAnalysis, index: Option<&dyn CrossFileLookup>, equation: impl FnOnce(&mut Asking) -> Equation) -> KeyOwners {
    solved(here, index, |s| {
        let mut asking = s.asking(s.of.clone());
        let equation = equation(&mut asking);
        s.add(None, equation, asking.files)
    })
}

fn solved<'q>(here: &'q FileAnalysis, index: Option<&'q dyn CrossFileLookup>, root: impl FnOnce(&mut Solver<'q>) -> usize) -> KeyOwners {
    let _query = crate::util::query_budget::enter();
    let mut solver = Solver {
        here,
        of: AskedOf::This(here.content()),
        index,
        filing: index.and_then(crate::model::witnesses::key_owners_filing),
        unknowns: Vec::new(),
        named: QueryMap::default(),
        writes: Vec::new(),
        writes_named: QueryMap::default(),
        files: QueryMap::default(),
        due: BTreeSet::new(),
    };
    let root = root(&mut solver);
    solver.find();
    solver.settle_roles();
    let found = handed(solver.unknowns[root].found.clone());
    let answers = solver.unknowns.into_iter().filter(|u| !u.settled).filter_map(|u| {
        let question = u.question.filter(|q| matches!(q.of, AskedOf::File(_)) || here.content_generation().is_some())?;
        Some((question, KeyOwnersEntry { found: u.found }))
    });
    if let (Some(idx), Some(filing)) = (index, solver.filing) {
        crate::model::witnesses::key_owners_remember(idx, filing, answers);
    }
    KeyOwners { owners: found.into_iter().map(|f| Held { owner: f.owner, role: f.role, home: f.home }).collect() }
}

/// The owners a reader is handed, in the order they are listed: of more than
/// it takes, those the fewest levels down, where a slot that holds levels of
/// itself keeps its nearest.
fn handed(mut found: Vec<Found>) -> Vec<Found> {
    fn levels(mut owner: &HashKeyOwner) -> usize {
        let mut n = 0;
        while let HashKeyOwner::Held { holder, .. } = owner {
            (owner, n) = (holder, n + 1);
        }
        n
    }
    found.sort_by(|a, b| (a.closes, levels(&a.owner)).cmp(&(b.closes, levels(&b.owner))).then_with(|| a.rank.cmp(&b.rank)));
    let past = found.iter().filter(|f| !f.closes).count();
    found.drain(OWNER_CAP.min(past)..past);
    found.sort_by(|a, b| a.rank.cmp(&b.rank));
    found
}

impl<'q> Solver<'q> {
    fn asking(&self, of: AskedOf) -> Asking<'q> {
        Asking { index: self.index, of, files: Vec::new() }
    }

    /// The unknown `question` names, and whether it is new here.
    fn unknown(&mut self, question: &KeyOwnersQuestion) -> (usize, bool) {
        if let Some(&n) = self.named.get(question) {
            return (n, false);
        }
        if let Some(entry) = self.filing.as_ref().and_then(|filing| filing.settled(question)) {
            crate::util::ghost_stats::count("key_owners.memo.hit");
            let n = self.unknowns.len();
            self.named.insert(question.clone(), n);
            self.unknowns.push(Unknown {
                question: Some(question.clone()),
                equation: Equation::default(),
                found: entry.found.clone(),
                readers: QueryMap::default(),
                written_at: None,
                routes: Vec::new(),
                settled: true,
            });
            return (n, false);
        }
        let mut asking = self.asking(question.of.clone());
        let equation = match &question.of {
            AskedOf::This(_) => self.here.key_owner_equation(&question.ask, &mut asking),
            AskedOf::File(path) => self.file(path).key_owner_equation(&question.ask, &mut asking),
        };
        (self.add(Some(question.clone()), equation, asking.files), true)
    }

    fn file(&mut self, path: &CanonicalPath) -> Arc<FileAnalysis> {
        let index = self.index.expect("only an index names another file");
        let (module, whole) = self.files.get_mut(path).expect("an equation names a file with its module");
        Arc::clone(whole.get_or_insert_with(|| index.whole_present(module)))
    }

    fn add(&mut self, question: Option<KeyOwnersQuestion>, equation: Equation, files: Vec<Arc<CachedModule>>) -> usize {
        crate::util::ghost_stats::count("key_owners.asked");
        for module in files {
            self.files.entry(module.path.clone()).or_insert((module, None));
        }
        let n = self.unknowns.len();
        if let Some(q) = &question {
            self.named.insert(q.clone(), n);
        }
        self.unknowns.push(Unknown {
            question,
            equation,
            found: Vec::new(),
            readers: QueryMap::default(),
            written_at: None,
            routes: Vec::new(),
            settled: false,
        });
        self.due.insert((1, n));
        n
    }

    /// Read every unknown until no answer grows, earliest round first: what
    /// a round reads is complete when it is read, a question first asked at
    /// a late round catching up before its asker goes on.
    fn find(&mut self) {
        use crate::util::query_budget::{charge, spent, Cost};
        while let Some((round, n)) = self.due.pop_first() {
            if spent().is_some() {
                return;
            }
            charge(Cost { work: 1 + self.unknowns[n].equation.terms.len() as u64, bytes: std::mem::size_of::<Unknown>() as u64 });
            let Some(routes) = self.routes(n, round) else {
                self.due.insert((round, n));
                continue;
            };
            let new = self.new_owners(n, round, &routes);
            self.unknowns[n].routes = routes;
            if new.is_empty() {
                continue;
            }
            charge(Cost { work: 0, bytes: (new.len() * std::mem::size_of::<Found>()) as u64 });
            if let Some((writes, value)) = self.unknowns[n].written_at {
                self.list_write(writes, value, new.iter().map(|f| (f.owner.clone(), round)).collect());
            }
            self.unknowns[n].found.extend(new);
            if round < LAST_ROUND {
                let readers: Vec<(u32, usize)> = self.unknowns[n].readers.iter().map(|(&r, &from)| (from.max(round + 1), r)).collect();
                self.due.extend(readers);
            }
        }
    }

    /// Where the terms of `n` read their owners at `round`. `None` when one
    /// reads a question asked here first, which has rounds to catch up on.
    fn routes(&mut self, n: usize, round: u32) -> Option<Vec<Route>> {
        let equation = std::mem::take(&mut self.unknowns[n].equation);
        let of = self.unknowns[n].question.as_ref().map_or_else(|| self.of.clone(), |q| q.of.clone());
        let same_file = |ask: &Ask| KeyOwnersQuestion { of: of.clone(), ask: ask.clone() };
        let mut routes = Vec::with_capacity(equation.terms.len());
        let mut behind = false;
        for (term, t) in equation.terms.iter().enumerate() {
            match t {
                Term::Owner(_) => routes.push(Route::Stated { term }),
                Term::Of(q) => routes.push(Route::Answer { term, base: None, of: self.reads(n, q, round, &mut behind) }),
                Term::Under { of: base, key } => {
                    let base = self.reads(n, &same_file(base), round, &mut behind);
                    // A level hangs from an owner this file can read: a
                    // lexical's group minted in another file names a scope
                    // of that file.
                    let owners: Vec<(HashKeyOwner, Arc<Rank>)> = self.unknowns[base]
                        .found
                        .iter()
                        .filter(|f| f.round < round && f.home.is_none())
                        .map(|f| (f.owner.clone(), Arc::clone(&f.rank)))
                        .collect();
                    for (owner, rank) in owners {
                        let held = same_file(&Ask::Held { owner, key: key.clone() });
                        routes.push(Route::Answer { term, base: Some(rank), of: self.reads(n, &held, round, &mut behind) });
                    }
                }
                Term::Stored { owner, key } => {
                    let writes = self.key_writes(&of, key, round, &mut behind);
                    let KeyWrites { values, under, readers } = &mut self.writes[writes];
                    let under = under.get(owner).map_or(&[][..], Vec::as_slice);
                    let readers = readers.entry(owner.clone()).or_default();
                    if !readers.iter().any(|(r, _)| *r == n) {
                        readers.push((n, round));
                        self.due.extend(under.iter().filter(|(_, known)| *known >= round && *known < LAST_ROUND).map(|(_, known)| (known + 1, n)));
                    }
                    let known: Vec<(usize, Span)> = under.iter().filter(|(_, known)| *known < round).map(|(v, _)| (*v, values[*v])).collect();
                    for (term, value) in known {
                        let value = same_file(&Ask::Value { value, holder: vec![owner.held(key)] });
                        routes.push(Route::Answer { term, base: None, of: self.reads(n, &value, round, &mut behind) });
                    }
                }
            }
        }
        self.unknowns[n].equation = equation;
        (!behind).then_some(routes)
    }

    /// The writes of `key` in the file `of` names, every written key's owners
    /// asked the first time.
    fn key_writes(&mut self, of: &AskedOf, key: &str, round: u32, behind: &mut bool) -> usize {
        let name = (of.clone(), key.to_string());
        if let Some(&writes) = self.writes_named.get(&name) {
            return writes;
        }
        let found = match of {
            AskedOf::This(_) => self.here.values_written_under(key),
            AskedOf::File(path) => self.file(path).values_written_under(key),
        };
        let writes = self.writes.len();
        self.writes_named.insert(name, writes);
        self.writes.push(KeyWrites { values: found.iter().map(|(_, value)| *value).collect(), ..KeyWrites::default() });
        for (value, (site, _)) in found.into_iter().enumerate() {
            let site = match site {
                WrittenAt::Declared(owner) => {
                    self.list_write(writes, value, vec![(owner, 0)]);
                    continue;
                }
                WrittenAt::Key(site) => site,
            };
            let (site, new) = self.unknown(&KeyOwnersQuestion { of: of.clone(), ask: Ask::Key(site) });
            *behind |= new && round > 1;
            self.unknowns[site].written_at = Some((writes, value));
            let known = self.unknowns[site].found.iter().map(|f| (f.owner.clone(), f.round)).collect();
            self.list_write(writes, value, known);
        }
        writes
    }

    /// List `value` under each owner its key was found to have at a round,
    /// and under the wider lookup that finds it too.
    fn list_write(&mut self, writes: usize, value: usize, owners: Vec<(HashKeyOwner, u32)>) {
        let KeyWrites { under, readers, .. } = &mut self.writes[writes];
        for (owner, round) in owners {
            for owner in owner.wider().into_iter().chain([owner]) {
                under.entry(owner.clone()).or_default().push((value, round));
                if round < LAST_ROUND {
                    let readers = readers.get(&owner).into_iter().flatten();
                    self.due.extend(readers.map(|&(n, from)| (from.max(round + 1), n)));
                }
            }
        }
    }

    /// The unknown `question` names, read by `n` from `round` on.
    fn reads(&mut self, n: usize, question: &KeyOwnersQuestion, round: u32, behind: &mut bool) -> usize {
        let (of, new) = self.unknown(question);
        // The first round reads nothing yet.
        *behind |= new && round > 1;
        let Unknown { found, readers, .. } = &mut self.unknowns[of];
        if let std::collections::hash_map::Entry::Vacant(reader) = readers.entry(n) {
            reader.insert(round);
            // A settled answer's later owners land at their own rounds.
            self.due.extend(found.iter().filter(|f| f.round >= round && f.round < LAST_ROUND).map(|f| (f.round + 1, n)));
        }
        of
    }

    /// The analysis the question at `n` is put to.
    fn asked_of(&self, n: usize) -> &AskedOf {
        self.unknowns[n].question.as_ref().map_or(&self.of, |q| &q.of)
    }

    /// The file `f` was minted in, as `n` reads it off the answer `of`: a
    /// file-local owner of another file is that file's.
    fn home_seen_from(&self, n: usize, of: usize, f: &Found) -> Option<CanonicalPath> {
        match self.asked_of(of) {
            AskedOf::File(path) if f.home.is_none() && file_local(&f.owner) && self.asked_of(n) != self.asked_of(of) => Some(path.clone()),
            _ => f.home.clone(),
        }
    }

    /// The owners `routes` bring `n` at `round` that it does not have, first
    /// listed first, up to the cap; its group with the first round.
    fn new_owners(&self, n: usize, round: u32, routes: &[Route]) -> Vec<Found> {
        let Unknown { equation, found, .. } = &self.unknowns[n];
        let has = |have: &[Found], owner: &HashKeyOwner, home: &Option<CanonicalPath>| have.iter().any(|h| h.owner == *owner && h.home == *home);
        let landed = |owner: HashKeyOwner, home, rank: Rank| Found { owner, home, round, rank: Arc::new(rank), closes: false, role: OwnerRole::Holder };
        let mut new: Vec<Found> = Vec::new();
        if round == 1 {
            for (i, o) in equation.group.iter().enumerate().filter(|(i, o)| !equation.group[..*i].contains(o)) {
                let rank = Rank { term: usize::MAX - equation.group.len() + i, base: None, from: None };
                new.push(Found { closes: true, ..landed(o.clone(), None, rank) });
            }
        }
        let mut brought: Vec<Found> = Vec::new();
        for route in routes {
            match route {
                Route::Stated { term } => {
                    let Term::Owner(owner) = &equation.terms[*term] else { unreachable!("a stated route is an owner's") };
                    brought.push(landed(owner.clone(), None, Rank { term: *term, base: None, from: None }));
                }
                Route::Answer { term, base, of } => {
                    for f in self.unknowns[*of].found.iter().filter(|f| f.round < round) {
                        let home = self.home_seen_from(n, *of, f);
                        if !has(found, &f.owner, &home) {
                            brought.push(landed(f.owner.clone(), home, Rank { term: *term, base: base.clone(), from: Some(Arc::clone(&f.rank)) }));
                        }
                    }
                }
            }
        }
        brought.sort_by(|a, b| a.rank.cmp(&b.rank));
        let mut room = FOUND_CAP.saturating_sub(found.iter().filter(|f| !f.closes).count());
        for f in brought {
            if room == 0 {
                break;
            }
            if !has(found, &f.owner, &f.home) && !has(&new, &f.owner, &f.home) {
                new.push(f);
                room -= 1;
            }
        }
        new
    }

    /// Say which owners are sources, once every answer is whole: a stated
    /// owner, one some term brings as a source, and the group of a value
    /// nothing else owns, under its first role (a returned parameter's
    /// input).
    fn settle_roles(&mut self) {
        let mut due: BTreeSet<usize> = (0..self.unknowns.len()).filter(|&n| !self.unknowns[n].settled).collect();
        // An answer is asked after what asks for it, so the last first.
        while let Some(n) = due.pop_last() {
            let Unknown { equation, found, .. } = &self.unknowns[n];
            let mut sources: Vec<usize> = Vec::new();
            let mut sourced = |owner: &HashKeyOwner, home: &Option<CanonicalPath>| {
                sources.extend(found.iter().position(|f| f.role == OwnerRole::Holder && f.owner == *owner && f.home == *home));
            };
            if found.iter().all(|f| f.closes) {
                equation.group.first().into_iter().for_each(|o| sourced(o, &None));
            }
            for route in self.unknowns[n].routes.iter() {
                match route {
                    Route::Stated { term } => {
                        let Term::Owner(owner) = &equation.terms[*term] else { unreachable!("a stated route is an owner's") };
                        sourced(owner, &None);
                    }
                    Route::Answer { of, .. } => {
                        for f in self.unknowns[*of].found.iter().filter(|f| f.role == OwnerRole::Source) {
                            sourced(&f.owner, &self.home_seen_from(n, *of, f));
                        }
                    }
                }
            }
            if sources.is_empty() {
                continue;
            }
            for i in sources {
                self.unknowns[n].found[i].role = OwnerRole::Source;
            }
            due.extend(self.unknowns[n].readers.keys().copied());
        }
    }
}
