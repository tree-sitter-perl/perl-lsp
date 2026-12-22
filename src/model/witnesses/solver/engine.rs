//! The engine's side of the solver: a cycle's equations, spelled as the
//! engine holds them (each frame's answer with the frames it waited on held
//! by name, `InferredType::Pending`), turned into the solver's terms, solved,
//! and read back as engine types.
//!
//! A frame's equation is its body chased once: a hold of a frame by name is
//! that frame's unknown, a hold of a part of it (`Pending { part }`) a read
//! of the unknown, and the join and the wrappers are the solver's operators.
//! A hold that carries a copy (`so_far`) is a later pass's, not an equation's.

pub use crate::solver::graph::LangRules;
use crate::solver::ir;
use crate::solver::ty::Ty;
use crate::solver::graph::N;
use crate::model::file_analysis::{DefName, InferredType, KTerm, Keyer, Lower, Unlowered};
use std::collections::HashMap;

/// Why a system could not be spelled as the solver's terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unspelled {
    /// A hold carries a copy of the answer so far: a later pass's value.
    Copy,
    /// A hold names a frame outside the system.
    Foreign(u32),
    /// The solver refused the system (its message).
    Refused(String),
    /// The query's budget ran out while the system settled.
    Spent,
}

/// One unknown's equation: a frame's name and its body's answer, or an aux
/// unknown's operation on a value held by name.
pub struct Equation<'a> {
    pub name: u32,
    pub term: EqTerm<'a>,
}

#[derive(Clone, Copy)]
pub enum EqTerm<'a> {
    Body(&'a InferredType),
    Aux(&'a Aux),
}

/// An operation the chase met on a value it holds only by name (a frame
/// still being solved): the write or the read as a term, under a fresh
/// unknown of its own that the reader holds by name (`lab/IR.md` aux
/// unknowns). Never dropped, never guessed: the solver applies it.
#[derive(Debug, Clone)]
pub struct Aux {
    pub base: InferredType,
    pub op: AuxOp,
}

impl AuxOp {
    /// A write of nothing typed at a key nothing names: applying it twice is
    /// applying it once.
    fn is_opening(&self) -> bool {
        use crate::model::file_analysis::WriteKey;
        matches!(self, AuxOp::Extend { hops, value: None, replaces: false } if hops.iter().all(|h| matches!(h, WriteKey::Unknown | WriteKey::AnyKey | WriteKey::AnyIndex)))
    }
}

#[derive(Debug, Clone)]
pub enum AuxOp {
    /// `extend_in_place(base, hops, value, replaces)`.
    Extend { hops: Vec<crate::model::file_analysis::WriteKey>, value: Option<InferredType>, replaces: bool },
    /// A `Projected` step read out of the base.
    Project(crate::model::witnesses::ProjectionStep),
    /// A method call on the base as receiver: what each class the receiver
    /// may be answers (`SendCall::cases`), and the top where the receiver
    /// may be a value nothing types.
    Send(Box<SendCall>),
    /// A reference taken to the base (`\@a`, `\%h` when `hash`): the same
    /// container held by reference.
    Reference { hash: bool },
    /// A question this file's chase would put to the index (an exit): held
    /// as an unknown the reader answers with its own index (`AskCall`). The
    /// base is the receiver the question carries (`Unknown` where it
    /// carries none, `AskCall::on_receiver`).
    Ask(Box<AskCall>),
    /// A slot's writes laid over its base until they add nothing: each runs
    /// any number of times, in any order, so the slot is the least `S` with
    /// `S = base ⊔ ⋃ extend(S, w)` (`lower_extensions_on_stack`'s re-lay,
    /// solved once over the name `S` where the base or a write holds one).
    Relay { writes: Vec<(Vec<crate::model::file_analysis::WriteKey>, Option<InferredType>)> },
}

/// An exit of a chase solved with no index: the question, with what the
/// reader's index answered once it is asked.
#[derive(Debug, Clone)]
pub struct AskCall {
    pub question: Question,
    pub args: crate::model::witnesses::reducers::PassedArgs,
    pub exact: bool,
    pub demand: crate::model::witnesses::reducers::Handed,
    /// Whether the question carries a receiver (the aux's base).
    pub on_receiver: bool,
    pub answer: Option<InferredType>,
    /// What the asking frame answers when the reader's index answers the
    /// question nothing: the file's own value of the key, which the reader's
    /// answer stands in for when it has one, as the class ladder's answer
    /// stands in for the local one when the file is read.
    pub otherwise: Option<InferredType>,
}

/// What an exit asks: a call the index dispatches, or an attachment it reads.
#[derive(Debug, Clone)]
pub enum Question {
    Call(crate::model::witnesses::Callee),
    Read(crate::model::witnesses::WitnessAttachment),
    /// A contract the file states (a plugin's), applied to the receiver
    /// and arguments the asker fills in: what the dispatched callee answers
    /// once they are known, read by the reader with no decode of the file.
    Stated(Box<crate::model::witnesses::ReturnExpr>),
}

/// A call whose receiver the solver holds by name. Its cases are filled
/// when its system is solved: one per class the system can reach, each the
/// call dispatched on that class alone.
#[derive(Debug, Clone)]
pub struct SendCall {
    pub site: tree_sitter::Point,
    pub callee: crate::model::witnesses::Callee,
    pub args: crate::model::witnesses::reducers::PassedArgs,
    pub exact: bool,
    pub demand: crate::model::witnesses::reducers::Handed,
    pub home: SendHome,
    pub cases: Vec<(Receiver, Option<InferredType>)>,
}

/// Which systems can fill a call's cases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendHome {
    /// A callee only the bag the call was met in names (a code value, a sub
    /// of the file's own): only a system solved over that bag (its address)
    /// dispatches it.
    Bag(usize),
    /// A callee named the same in every file: any reader's index dispatches
    /// it, so the call can be stored with its file's answer.
    Index,
}

impl SendCall {
    /// The home of a call to `callee` met in `bag`.
    pub fn home_of(callee: &crate::model::witnesses::Callee, bag: &crate::model::witnesses::WitnessBag) -> SendHome {
        match callee.is_portable() {
            true => SendHome::Index,
            false => SendHome::Bag(bag as *const _ as usize),
        }
    }

    /// Whether a system solved over `bag` can fill this call's cases.
    pub fn fills_in(&self, bag: &crate::model::witnesses::WitnessBag) -> bool {
        match self.home {
            SendHome::Index => true,
            SendHome::Bag(at) => at == bag as *const _ as usize,
        }
    }
}

/// Aux names live above every frame name a query hands out.
pub const AUX_BASE: u32 = 1 << 30;

/// The live aux equations, with what each names and a hash of what it is,
/// kept in step with every write: a system is found by the names its
/// equations hold, and a mint finds its twin by what it is, without
/// walking every equation of the query.
#[derive(Default)]
struct AuxTable {
    map: HashMap<u32, Aux>,
    holds: held::Holds,
    by_shape: HashMap<u64, Vec<u32>>,
    /// For the unknowns of both tables: whether one is closed, that is,
    /// it and all it holds to any depth are live unknowns with names.
    /// Kept between systems (`system`), and kept here so it moves with the
    /// tables it describes (`Tables`). Entries leave only as `system`
    /// drops them: dropping one alone leaves the answers of its holders
    /// standing with nothing to lead a later change to them.
    closed: HashMap<u32, bool, crate::solver::FixedState>,
}

/// The frames set aside for a later system, each with the names its body
/// holds other than its own and who holds whom, kept in step with every
/// write as `AuxTable` is.
#[derive(Default)]
struct DeferredTable {
    map: HashMap<u32, InferredType>,
    holds: held::Holds,
}

mod held {
    use std::collections::{HashMap, HashSet};

    /// What each unknown of a table names, and who holds whom. Its fields
    /// are written only here, so no write can miss `changed`: what
    /// `AuxTable::closed` keeps is true only while every unknown whose
    /// names moved is listed.
    #[derive(Default)]
    pub(super) struct Holds {
        names: HashMap<u32, Vec<u32>>,
        held_by: HashMap<u32, HashSet<u32>>,
        changed: HashSet<u32, crate::solver::FixedState>,
    }

    impl Holds {
        /// File `k` as naming `names`.
        pub(super) fn file(&mut self, k: u32, names: Vec<u32>) {
            self.unfile(k);
            for n in &names {
                self.held_by.entry(*n).or_default().insert(k);
            }
            self.names.insert(k, names);
        }

        /// Take `k` out, from under each name it held too.
        pub(super) fn unfile(&mut self, k: u32) {
            self.changed.insert(k);
            let Some(names) = self.names.remove(&k) else { return };
            for n in &names {
                if let Some(v) = self.held_by.get_mut(n) {
                    v.remove(&k);
                    if v.is_empty() {
                        self.held_by.remove(n);
                    }
                }
            }
        }

        pub(super) fn names(&self, k: u32) -> Option<&[u32]> {
            self.names.get(&k).map(Vec::as_slice)
        }

        pub(super) fn each(&self) -> impl Iterator<Item = (u32, &[u32])> {
            self.names.iter().map(|(k, ns)| (*k, ns.as_slice()))
        }

        /// The unknowns of this table whose equation names `n`.
        pub(super) fn holders(&self, n: u32) -> impl Iterator<Item = u32> + '_ {
            self.held_by.get(&n).into_iter().flatten().copied()
        }

        /// The unknowns filed or taken out since the last call.
        pub(super) fn take_changed(&mut self) -> HashSet<u32, crate::solver::FixedState> {
            std::mem::take(&mut self.changed)
        }
    }
}

impl DeferredTable {
    fn index(&mut self, k: u32) {
        let Some(b) = self.map.get(&k) else { return };
        let ns: Vec<u32> = b.passes_named().into_iter().filter(|n| *n != k).collect();
        self.holds.file(k, ns);
    }

    fn unindex(&mut self, k: u32) {
        self.holds.unfile(k);
    }

    fn insert(&mut self, k: u32, body: InferredType) {
        self.unindex(k);
        self.map.insert(k, body);
        self.index(k);
    }

    fn remove(&mut self, k: &u32) -> Option<InferredType> {
        self.unindex(*k);
        self.map.remove(k)
    }

    fn get(&self, k: &u32) -> Option<&InferredType> {
        self.map.get(k)
    }

    fn contains_key(&self, k: &u32) -> bool {
        self.map.contains_key(k)
    }

    fn keys(&self) -> impl Iterator<Item = &u32> {
        self.map.keys()
    }

    fn len(&self) -> usize {
        self.map.len()
    }

    fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Change the body of `k` in place, its index after it.
    fn edit(&mut self, k: u32, f: impl FnOnce(&mut InferredType)) {
        if !self.map.contains_key(&k) {
            return;
        }
        self.unindex(k);
        if let Some(b) = self.map.get_mut(&k) {
            f(b);
        }
        self.index(k);
    }

    /// Change every body in place; `f` says whether it changed one, and
    /// only those are filed again.
    fn edit_all(&mut self, mut f: impl FnMut(&mut InferredType) -> bool) {
        let keys: Vec<u32> = self.map.keys().copied().collect();
        for k in keys {
            let changed = self.map.get_mut(&k).is_some_and(&mut f);
            if changed {
                self.unindex(k);
                self.index(k);
            }
        }
    }
}

fn shape_hash(a: &Aux) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    a.base.hash(&mut h);
    format!("{:?}", a.op).hash(&mut h);
    h.finish()
}

impl AuxTable {
    fn len(&self) -> usize {
        self.map.len()
    }

    fn get(&self, k: &u32) -> Option<&Aux> {
        self.map.get(k)
    }

    fn unindex(&mut self, k: u32) {
        if let Some(old) = self.map.get(&k) {
            let h = shape_hash(old);
            if let Some(v) = self.by_shape.get_mut(&h) {
                v.retain(|n| *n != k);
                if v.is_empty() {
                    self.by_shape.remove(&h);
                }
            }
        }
        self.holds.unfile(k);
    }

    fn index(&mut self, k: u32) {
        let Some(a) = self.map.get(&k) else { return };
        self.holds.file(k, aux_names(a));
        self.by_shape.entry(shape_hash(a)).or_default().push(k);
    }

    fn insert(&mut self, k: u32, a: Aux) {
        self.unindex(k);
        self.map.insert(k, a);
        self.index(k);
    }

    fn remove(&mut self, k: &u32) -> Option<Aux> {
        self.unindex(*k);
        self.map.remove(k)
    }

    /// Change the equation of `k` in place, its index after it.
    fn edit(&mut self, k: u32, f: impl FnOnce(&mut Aux)) {
        if !self.map.contains_key(&k) {
            return;
        }
        self.unindex(k);
        if let Some(a) = self.map.get_mut(&k) {
            f(a);
        }
        self.index(k);
    }

    fn keys(&self) -> impl Iterator<Item = &u32> {
        self.map.keys()
    }

    /// The live aux whose equation is `a`, if one is.
    fn find(&self, same: impl Fn(&Aux) -> bool, h: u64) -> Option<u32> {
        self.by_shape.get(&h)?.iter().copied().find(|k| self.map.get(k).is_some_and(&same))
    }
}

thread_local! {
    static AUX: std::cell::RefCell<AuxTable> = Default::default();
    /// Frames whose body holds a frame still open above them: their
    /// equation joins the system of the outermost frame they hold, and
    /// their answer is their own name until that system is solved.
    static DEFERRED: std::cell::RefCell<DeferredTable> = Default::default();
    static AUX_NEXT: std::cell::Cell<u32> = const { std::cell::Cell::new(AUX_BASE) };
    /// Aux unknowns whose terms a closing name was read into: the ones that
    /// may now hold nothing outside their own system (`set_aside_closed`).
    static REREAD: std::cell::RefCell<std::collections::HashSet<u32>> = Default::default();
    /// The tables of every query open below the innermost, put away while
    /// it runs: a query's unknowns are its own, so one query nested in
    /// another (a stored row recorded while a reader fills a call, a fresh
    /// query for a bucket's owners) neither solves nor forgets the outer
    /// one's, and its scans see only its own equations.
    static OUTER: std::cell::RefCell<Vec<Tables>> = Default::default();
    /// The frames whose body is being chased once, whose names are
    /// unknowns of a system the solver will take. A query's frame names are
    /// its own (`QueryState::name_pass`), so they never reach another
    /// query's table.
    static FRAMES_OPEN: std::cell::RefCell<std::collections::HashSet<u32>> = Default::default();
}

/// One query's set-aside equations: its aux unknowns, its deferred frames
/// and the aux a closing name was read into.
#[derive(Default)]
struct Tables {
    aux: AuxTable,
    deferred: DeferredTable,
    reread: std::collections::HashSet<u32>,
    frames: std::collections::HashSet<u32>,
}

impl Tables {
    fn take() -> Tables {
        Tables {
            aux: AUX.with(|a| std::mem::take(&mut *a.borrow_mut())),
            deferred: DEFERRED.with(|d| std::mem::take(&mut *d.borrow_mut())),
            reread: REREAD.with(|r| std::mem::take(&mut *r.borrow_mut())),
            frames: FRAMES_OPEN.with(|f| std::mem::take(&mut *f.borrow_mut())),
        }
    }

    fn put(self) {
        AUX.with(|a| *a.borrow_mut() = self.aux);
        DEFERRED.with(|d| *d.borrow_mut() = self.deferred);
        REREAD.with(|r| *r.borrow_mut() = self.reread);
        FRAMES_OPEN.with(|f| *f.borrow_mut() = self.frames);
    }
}

/// One query's solver tables, from its start to its end. `depth` is how
/// many queries were open below it: only the innermost query's tables are
/// the current ones.
pub struct Scope {
    depth: usize,
}

impl Scope {
    /// Forget every unknown this scope minted, its aux and the frames it
    /// set aside: a run whose answer was copied out (a stored system) owns
    /// no name another query reads.
    pub fn forget_minted(&self) {
        assert_eq!(OUTER.with(|o| o.borrow().len()), self.depth, "forget_minted on a scope that is not the innermost");
        let frames = FRAMES_OPEN.with(|f| std::mem::take(&mut *f.borrow_mut()));
        drop(Tables::take());
        FRAMES_OPEN.with(|f| *f.borrow_mut() = frames);
    }

    pub fn enter() -> Scope {
        let depth = OUTER.with(|o| {
            let mut o = o.borrow_mut();
            o.push(Tables::take());
            o.len()
        });
        crate::model::witnesses::lazy::spelling_opens();
        Scope { depth }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        crate::model::witnesses::lazy::spelling_closes();
        let mine = Tables::take();
        if let Some(outer) = OUTER.with(|o| o.borrow_mut().pop()) {
            outer.put();
        }
        // A question closes every name it opened (`system` takes each
        // set-aside equation whose names all lie in a solved system), and
        // solves every aux unknown it minted.
        for (left, what) in [(!mine.deferred.is_empty(), "deferred"), (mine.aux.len() != 0, "aux")] {
            if !left {
                continue;
            }
            if cfg!(any(test, debug_assertions)) && !std::thread::panicking() {
                panic!("a question ended with a {what} unknown unsolved");
            }
            crate::util::ghost_stats::count(&format!("solver.{what}.unclosed"));
            crate::util::ghost_stats::count_for_file(&format!("solver.{what}.unclosed"), 1);
        }
    }
}

pub fn frame_opens(name: u32) {
    FRAMES_OPEN.with(|f| f.borrow_mut().insert(name));
}

pub fn frame_closes(name: u32) {
    FRAMES_OPEN.with(|f| f.borrow_mut().remove(&name));
}

/// Whether an operation on `name` held with no value is the solver's: a
/// frame the innermost query is chasing, or an aux unknown of one.
pub fn solves(name: u32) -> bool {
    is_aux(name) || is_free(name) || is_deferred(name) || frame_open(name)
}

/// Where a foreign name lives (diagnostic).
pub fn foreign_kind(name: u32) -> &'static str {
    if is_aux(name) {
        return "aux";
    }
    if is_deferred(name) {
        return "deferred";
    }
    match OUTER.with(|o| o.borrow().iter().any(|t| t.frames.contains(&name))) {
        true => "outer_query",
        false => "closed",
    }
}

/// Whether `name` is a frame the innermost query is chasing.
pub fn frame_open(name: u32) -> bool {
    FRAMES_OPEN.with(|f| f.borrow().contains(&name))
}

/// Set the frame `name`'s equation aside until the system of a frame open
/// above it is solved: `body` holds that frame.
pub fn defer_frame(name: u32, body: InferredType) {
    crate::util::ghost_stats::count("solver.frame.deferred");
    DEFERRED.with(|d| d.borrow_mut().insert(name, body));
}

pub fn is_deferred(name: u32) -> bool {
    DEFERRED.with(|d| d.borrow().contains_key(&name))
}

/// An unknown set aside for a later system: an aux or a deferred frame.
fn is_unknown(name: u32) -> bool {
    is_aux(name) || is_deferred(name)
}

/// The live unknowns set aside (aux and deferred frames), each with the
/// names its equation holds other than its own.
fn live_unknowns() -> Vec<(u32, Vec<u32>)> {
    let mut v: Vec<(u32, Vec<u32>)> = AUX.with(|a| a.borrow().holds.each().map(|(k, ns)| (k, ns.to_vec())).collect());
    DEFERRED.with(|d| v.extend(d.borrow().holds.each().map(|(k, ns)| (k, ns.to_vec()))));
    v.sort_by_key(|(k, _)| *k);
    v
}

fn aux_names(a: &Aux) -> Vec<u32> {
    let mut n = a.base.passes_named();
    match &a.op {
        AuxOp::Extend { value: Some(v), .. } => n.extend(v.passes_named()),
        // a filled case is one of the call's equation's terms
        // its arguments and filled cases are its equation's terms
        AuxOp::Send(call) => {
            n.extend(call.args.iter().flat_map(InferredType::passes_named));
            n.extend(call.cases.iter().filter_map(|(_, t)| t.as_ref()).flat_map(InferredType::passes_named));
        }
        AuxOp::Ask(ask) => {
            n.extend(ask.args.iter().flat_map(InferredType::passes_named));
            n.extend(ask.answer.iter().flat_map(InferredType::passes_named));
            n.extend(ask.otherwise.iter().flat_map(InferredType::passes_named));
        }
        AuxOp::Relay { writes } => n.extend(writes.iter().filter_map(|(_, v)| v.as_ref()).flat_map(InferredType::passes_named)),
        AuxOp::Extend { value: None, .. } | AuxOp::Project(_) | AuxOp::Reference { .. } => {}
    }
    n
}

/// Whether `t`, through the unknowns it reaches, holds a frame open above
/// the frame `name`: its equations are then that frame's system's, not
/// `name`'s. A frame set aside (deferred) whose names all lie at or below
/// `name` is one of `name`'s own.
pub fn holds_frame_open_above(name: u32, t: &InferredType) -> bool {
    let mut names = t.passes_named();
    for k in aux_reached(t) {
        match aux_of(k) {
            Some(a) => names.extend(aux_names(&a)),
            None => names.extend(deferred_body(k).map(|b| b.passes_named()).unwrap_or_default()),
        }
    }
    names.into_iter().any(|p| p != name && !is_unknown(p) && frame_open(p))
}

/// A fresh aux unknown for `op` on `base`, held by name.
pub fn mint_aux(base: InferredType, op: AuxOp) -> InferredType {
    // One operation on one value is one unknown, however often the chase
    // meets it; an opening (a write of nothing typed at an unknown key) on
    // a value already so opened leaves it as it is.
    let same = |a: &Aux| a.base == base && format!("{:?}", a.op) == format!("{op:?}");
    if let InferredType::Pending { pass, so_far: None, part } = &base {
        if part.is_empty() && is_aux(*pass) && op.is_opening() && aux_of(*pass).is_some_and(|a| format!("{:?}", a.op) == format!("{op:?}")) {
            return base;
        }
    }
    let h = shape_hash(&Aux { base: base.clone(), op: op.clone() });
    if let Some(name) = AUX.with(|a| a.borrow().find(&same, h)) {
        return InferredType::pending(name, None);
    }
    let name = AUX_NEXT.with(|n| {
        let v = n.get();
        n.set(if v == u32::MAX { AUX_BASE } else { v + 1 });
        v
    });
    crate::util::ghost_stats::count(match op {
        AuxOp::Extend { .. } => "solver.aux.extend",
        AuxOp::Project(_) => "solver.aux.project",
        AuxOp::Send(_) => "solver.aux.send",
        AuxOp::Reference { .. } => "solver.aux.reference",
        AuxOp::Ask(_) => "solver.aux.ask",
        AuxOp::Relay { .. } => "solver.aux.relay",
    });
    AUX.with(|a| a.borrow_mut().insert(name, Aux { base, op }));
    InferredType::pending(name, None)
}

pub fn is_aux(name: u32) -> bool {
    name >= AUX_BASE
}

/// Free names (a stored system's receiver and arguments) live below the
/// aux names and above every frame name a query hands out.
pub const FREE_BASE: u32 = 1 << 29;

/// The free unknown `k` (0 = the receiver, 1 + n = argument n).
pub fn free(k: u32) -> InferredType {
    InferredType::pending(FREE_BASE + k, None)
}

pub fn is_free(name: u32) -> bool {
    (FREE_BASE..AUX_BASE).contains(&name)
}

/// Read every free unknown of `t`'s system as the value `bind` gives it:
/// the term and each aux equation it reaches, rewritten in place. What a
/// stored system says once a caller supplies its receiver and arguments,
/// before its calls are filled and it is solved.
pub fn instantiate(t: &InferredType, bind: &dyn Fn(u32) -> Option<InferredType>) -> InferredType {
    bind_names(t, &|n| if is_free(n) { bind(n - FREE_BASE) } else { None })
}

/// Read each name `bind` gives a value for as that value, in `t` and in
/// every equation of its system.
pub fn bind_names(t: &InferredType, bind: &dyn Fn(u32) -> Option<InferredType>) -> InferredType {
    rewrite_system(t, &|n| match n {
        InferredType::Pending { pass, so_far: None, part } if part.is_empty() => bind(*pass),
        _ => None,
    })
}

/// `t` and every equation of its system rewritten bottom-up by `post`.
pub fn rewrite_system(t: &InferredType, post: &dyn Fn(&InferredType) -> Option<InferredType>) -> InferredType {
    let mut sub = |n: &InferredType| post(n);
    let mut read = |x: &InferredType| x.rewrite(&mut |_| None, &mut sub).unwrap_or_else(|| x.clone());
    for k in aux_reached(t) {
        AUX.with(|a| {
            a.borrow_mut().edit(k, |aux| {
                aux.base = read(&aux.base);
                match &mut aux.op {
                    AuxOp::Extend { value: Some(v), .. } => *v = read(v),
                    AuxOp::Send(call) => {
                        call.args.iter_mut().for_each(|v| *v = read(v));
                        call.cases.iter_mut().filter_map(|(_, c)| c.as_mut()).for_each(|v| *v = read(v));
                    }
                    AuxOp::Ask(ask) => {
                        ask.args.iter_mut().for_each(|v| *v = read(v));
                        ask.answer.iter_mut().for_each(|v| *v = read(v));
                        ask.otherwise.iter_mut().for_each(|v| *v = read(v));
                    }
                    AuxOp::Relay { writes } => writes.iter_mut().filter_map(|(_, v)| v.as_mut()).for_each(|v| *v = read(v)),
                    AuxOp::Extend { value: None, .. } | AuxOp::Project(_) | AuxOp::Reference { .. } => {}
                }
            });
        });
        DEFERRED.with(|d| d.borrow_mut().edit(k, |b| *b = read(b)));
    }
    read(t)
}

/// The aux equation of `name`, while its system stands.
pub fn aux_of(name: u32) -> Option<Aux> {
    AUX.with(|a| a.borrow().get(&name).cloned())
}

/// The aux unknowns `t` reaches, through each aux's base and value, in the
/// order met.
pub fn aux_reached(t: &InferredType) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut stack: Vec<u32> = t.passes_named().into_iter().filter(|n| is_unknown(*n)).collect();
    while let Some(n) = stack.pop() {
        if !seen.insert(n) {
            continue;
        }
        out.push(n);
        let more = match aux_of(n) {
            Some(a) => aux_names(&a),
            None => DEFERRED.with(|d| d.borrow().holds.names(n).unwrap_or_default().to_vec()),
        };
        stack.extend(more.into_iter().filter(|m| is_unknown(*m)));
    }
    out
}

/// The system closing at frame `name`, whose body chased once is `body`:
/// the frame's equation and every live aux unknown whose names lie inside
/// the system (the frame, other aux of it). Solved by the order-free
/// solver: the frame's least value, and each aux unknown's. `Foreign`
/// when the body or an aux it reaches holds a frame still open above.
/// `names`: what each frame of the system is the value of, where the
/// engine knows (a recursion the solve closes is named by it).
pub fn solve_frame(name: u32, body: &InferredType, rules: LangRules, names: &dyn Fn(u32) -> Option<DefName>) -> Result<(Option<InferredType>, Vec<(u32, Option<InferredType>)>), Unspelled> {
    let inside = system(name, body);
    let auxes: Vec<(u32, Aux)> = AUX.with(|a| inside.iter().filter_map(|k| a.borrow().get(k).map(|x| (*k, x.clone()))).collect());
    let frames: Vec<(u32, InferredType)> = DEFERRED.with(|d| inside.iter().filter_map(|k| d.borrow().get(k).map(|b| (*k, b.clone()))).collect());
    let mut eqs = vec![Equation { name, term: EqTerm::Body(body) }];
    eqs.extend(frames.iter().map(|(k, b)| Equation { name: *k, term: EqTerm::Body(b) }));
    eqs.extend(auxes.iter().map(|(k, a)| Equation { name: *k, term: EqTerm::Aux(a) }));
    let out = solve_frames_named(&eqs, rules, names)?;
    let mut it = out.into_iter();
    let (_, frame) = it.next().expect("the frame's own equation");
    Ok((frame, it.collect()))
}

/// The calls of the system of frame `name` (body `body`) whose cases are
/// still to be filled, and the system's unknowns.
pub fn system_sends(name: u32, body: &InferredType) -> (Vec<(u32, SendCall)>, Vec<u32>) {
    let inside = system(name, body);
    let sends = inside
        .iter()
        .filter_map(|k| match aux_of(*k)?.op {
            AuxOp::Send(call) => Some((*k, *call)),
            _ => None,
        })
        .collect();
    (sends, inside)
}

/// The terms the solver reads the value of the aux `a` from (`SysKey`'s
/// lowering of each operation): a write's base and what it writes, a
/// read's base, a call's cases (`cases`, where given, stands for those of
/// a call still being filled), a question's answer. A call's receiver and
/// arguments, and a question's, are no part of its value: they reach it
/// only through what a case or the answer holds.
fn value_terms<'a>(a: &'a Aux, cases: Option<&'a [InferredType]>) -> Vec<&'a InferredType> {
    match &a.op {
        AuxOp::Extend { value, .. } => std::iter::once(&a.base).chain(value).collect(),
        AuxOp::Relay { writes } => std::iter::once(&a.base).chain(writes.iter().filter_map(|(_, v)| v.as_ref())).collect(),
        AuxOp::Project(_) | AuxOp::Reference { .. } => vec![&a.base],
        AuxOp::Send(call) => match cases {
            Some(ts) => ts.iter().collect(),
            None => call.cases.iter().filter_map(|(_, t)| t.as_ref()).collect(),
        },
        AuxOp::Ask(ask) => ask.answer.iter().collect(),
    }
}

/// Every receiver the call `send` can be dispatched on: each one its
/// receiver's value can hold, read off the terms that value is made of
/// through every unknown it reaches (`value_terms`). A receiver only
/// another call of the system reaches is no case of this one: the solver
/// reads a case only where the receiver is that class (`Guard::Isa`).
/// The walk follows the lowering's terms, so the two read the same value.
/// `frame` is the frame whose system is being filled, with its body (it
/// is no set-aside unknown, so its equation is not in the tables);
/// `filling` gives the cases of a call still being filled.
pub fn send_receivers(send: u32, frame: Option<(u32, &InferredType)>, filling: &dyn Fn(u32) -> Option<Vec<InferredType>>) -> Receivers {
    let mut out = Receivers::new();
    let Some(a) = aux_of(send) else { return out };
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut stack: Vec<u32> = Vec::new();
    let take = |t: &InferredType, out: &mut Receivers, stack: &mut Vec<u32>| {
        receivers_in(t, out);
        stack.extend(t.passes_named());
    };
    take(&a.base, &mut out, &mut stack);
    while let Some(n) = stack.pop() {
        if !seen.insert(n) {
            continue;
        }
        if let Some(a) = aux_of(n) {
            let filled = filling(n);
            for t in value_terms(&a, filled.as_deref()) {
                take(t, &mut out, &mut stack);
            }
        } else if let Some(b) = deferred_body(n) {
            take(&b, &mut out, &mut stack);
        } else if let Some((_, body)) = frame.filter(|(f, _)| *f == n) {
            take(body, &mut out, &mut stack);
        }
    }
    out
}

/// Each value a call can be dispatched on, by its case key.
pub type Receivers = std::collections::BTreeMap<Receiver, InferredType>;

/// A call's case key: what the solver tells the receiver apart by. Keys
/// order by their text alone, whichever kind they are, so a system's cases
/// (and so its memo key) stand in one order however its receivers are read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Receiver {
    /// A class, by its name (the solver's `isa`).
    Class(String),
    /// Any other value that names a class to dispatch on (an invocant, a
    /// parametric type, a branded value), held whole: the solver's opaque
    /// atom, by its spelling.
    Whole(String),
}

impl Receiver {
    fn text(&self) -> &str {
        match self {
            Receiver::Class(t) | Receiver::Whole(t) => t,
        }
    }
}

impl Ord for Receiver {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // A class name and a spelling never coincide (a spelling is a JSON
        // object), so the text alone is a total order.
        self.text().cmp(other.text()).then_with(|| matches!(self, Receiver::Whole(_)).cmp(&matches!(other, Receiver::Whole(_))))
    }
}

impl PartialOrd for Receiver {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Every receiver `t` names, keyed as the solver's send guards tell them
/// apart (`dispatched_in`): a class by its name, any other atom whole, so
/// a case filled for it is the case the solver reads. Each is dispatched
/// on as the invocant it is (`into_invocant`: `ref($self)`'s call runs on
/// the class it names), under the key of the value itself.
pub fn receivers_in(t: &InferredType, out: &mut Receivers) {
    use crate::solver::value::lower::Dispatched;
    crate::solver::value::lower::dispatched_in(t, &mut |d| match d {
        Dispatched::Class(c) => {
            out.entry(Receiver::Class(c.to_string())).or_insert_with(|| InferredType::ClassName(c.to_string()));
        }
        Dispatched::Atom(n) => {
            if let Some(atom) = crate::model::file_analysis::opaque_text(n) {
                out.entry(Receiver::Whole(atom)).or_insert_with(|| n.clone().into_invocant());
            }
        }
    });
}

/// Fill the cases of the call `name`.
pub fn set_send_cases(name: u32, cases: Vec<(Receiver, Option<InferredType>)>) {
    AUX.with(|a| {
        a.borrow_mut().edit(name, |aux| {
            if let AuxOp::Send(call) = &mut aux.op {
                call.cases = cases;
            }
        })
    });
}

/// Read each closed name of `passes` as its value in every equation still
/// set aside (a deferred frame's body, an aux's terms): a name closes once,
/// and an equation that outlives it would name a pass no system solves.
/// `close` reads the closed names in a batch of terms.
pub fn close_live(passes: &[(u32, Option<InferredType>)], close: &dyn Fn(&[&InferredType]) -> Vec<InferredType>) {
    let names = |t: &InferredType| t.passes_named().iter().any(|p| passes.iter().any(|(q, _)| q == p));
    let read = |terms: &mut [&mut InferredType]| -> bool {
        let at: Vec<usize> = (0..terms.len()).filter(|&i| names(terms[i])).collect();
        if at.is_empty() {
            return false;
        }
        let now = close(&at.iter().map(|&i| &*terms[i]).collect::<Vec<_>>());
        for (i, t) in at.into_iter().zip(now) {
            *terms[i] = t;
        }
        true
    };
    // Every set-aside equation is visited per close: charged as the walk it is.
    crate::util::query_budget::charge_work((DEFERRED.with(|d| d.borrow().len()) + AUX.with(|a| a.borrow().len())) as u64);
    DEFERRED.with(|d| d.borrow_mut().edit_all(|body| read(&mut [body])));
    AUX.with(|a| {
        let mut a = a.borrow_mut();
        let keys: Vec<u32> = a.keys().copied().collect();
        for k in keys {
            if !a.holds.names(k).is_some_and(|ns| ns.iter().any(|n| passes.iter().any(|(q, _)| q == n))) {
                continue;
            }
            a.edit(k, |aux| {
            let Aux { base, op } = aux;
            let mut terms: Vec<&mut InferredType> = vec![base];
            match op {
                AuxOp::Extend { value: Some(v), .. } => terms.push(v),
                AuxOp::Send(call) => {
                    let SendCall { args, cases, .. } = &mut **call;
                    terms.extend(args.iter_mut());
                    terms.extend(cases.iter_mut().filter_map(|(_, t)| t.as_mut()));
                }
                AuxOp::Ask(ask) => {
                    let AskCall { args, answer, otherwise, .. } = &mut **ask;
                    terms.extend(args.iter_mut());
                    terms.extend(answer.iter_mut());
                    terms.extend(otherwise.iter_mut());
                }
                AuxOp::Relay { writes } => terms.extend(writes.iter_mut().filter_map(|(_, v)| v.as_mut())),
                AuxOp::Extend { value: None, .. } | AuxOp::Project(_) | AuxOp::Reference { .. } => {}
            }
            if read(&mut terms) {
                REREAD.with(|r| r.borrow_mut().insert(k));
            }
            });
        }
    });
}

/// The first unknown set aside (a deferred frame or an aux) whose system
/// now holds nothing outside it: every name its equations held beyond the
/// system has closed (a closed name that reads as the top takes the names
/// beside it with it), so no system still to be solved will take it. An
/// unknown's value never waits on what holds it (an equation naming it
/// reads it once it closes), so it is solved where it is found, with the
/// system it holds. The unknown, a deferred frame's body, and the system's
/// unknowns (an aux's own name among them).
pub fn set_aside_closed() -> Option<(u32, Option<InferredType>, Vec<u32>)> {
    // Read once for every key tried: the table does not change while they
    // are.
    let table = live_unknowns();
    let live: HashMap<u32, Vec<u32>> = table.iter().cloned().collect();
    // Frames set aside, and the aux a closing name was read into: an aux
    // still being built (no name of it closed yet) is its frame's to solve.
    let mut keys: Vec<u32> = DEFERRED.with(|d| d.borrow().keys().copied().collect());
    REREAD.with(|r| keys.extend(r.borrow().iter().filter(|k| live.contains_key(k))));
    keys.sort_unstable();
    keys.dedup();
    // The walk below is work like any chase's: charged, so the query's
    // budget sees a run of closes that rescans a large live table.
    crate::util::query_budget::charge_work((table.len() + table.iter().map(|(_, ns)| ns.len()).sum::<usize>()) as u64);
    let blocked = held_open(&table, &live);
    keys.retain(|k| !blocked.contains(k));
    keys.into_iter().find_map(|k| {
        let body = deferred_body(k);
        let inside = system(k, body.as_ref().unwrap_or(&InferredType::pending(k, None)));
        let holds_only_itself = std::iter::once(&k)
            .chain(&inside)
            .all(|m| live.get(m).is_none_or(|ns| ns.iter().all(|n| *n == k || inside.binary_search(n).is_ok())));
        holds_only_itself.then_some((k, body, inside))
    })
}

/// The live unknowns that reach, through the names they hold, a name that
/// is no live unknown: a frame still open above, so no system holding them
/// can close yet (`set_aside_closed`'s check fails on that holder). One
/// backward pass from the holders of such names, where testing each key
/// with `system_in` rescanned the whole table per key, per close.
fn held_open(table: &[(u32, Vec<u32>)], live: &HashMap<u32, Vec<u32>>) -> std::collections::HashSet<u32> {
    let mut holders: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut stack: Vec<u32> = Vec::new();
    for (k, ns) in table {
        for n in ns {
            // An aux name no longer live is read where it stands, as
            // `aux_reached` takes it: only a frame name is held open.
            if is_aux(*n) || live.contains_key(n) {
                holders.entry(*n).or_default().push(*k);
            } else if n != k {
                stack.push(*k);
            }
        }
    }
    let mut out: std::collections::HashSet<u32> = std::collections::HashSet::new();
    while let Some(k) = stack.pop() {
        if out.insert(k) {
            stack.extend(holders.get(&k).into_iter().flatten().copied());
        }
    }
    out
}

/// Whether every call among the unknowns `inside` has a case for each
/// receiver it can be dispatched on (`send_receivers`): a call missing one
/// has no equation the solver can read without dispatching it.
pub fn sends_filled(inside: &[u32]) -> bool {
    inside.iter().all(|k| match aux_of(*k).map(|a| a.op) {
        Some(AuxOp::Send(call)) => send_receivers(*k, None, &|_| None).keys().all(|r| call.cases.iter().any(|(on, _)| on == r)),
        _ => true,
    })
}

/// Solve the unknowns `inside` set aside (aux and deferred frames), whose
/// equations name nothing outside them: each one's least value.
pub fn solve_set_aside(inside: &[u32], rules: LangRules, names: &dyn Fn(u32) -> Option<DefName>) -> Result<Vec<(u32, Option<InferredType>)>, Unspelled> {
    let auxes: Vec<(u32, Aux)> = AUX.with(|a| inside.iter().filter_map(|k| a.borrow().get(k).map(|x| (*k, x.clone()))).collect());
    let frames: Vec<(u32, InferredType)> = DEFERRED.with(|d| inside.iter().filter_map(|k| d.borrow().get(k).map(|b| (*k, b.clone()))).collect());
    let mut eqs: Vec<Equation> = frames.iter().map(|(k, b)| Equation { name: *k, term: EqTerm::Body(b) }).collect();
    eqs.extend(auxes.iter().map(|(k, a)| Equation { name: *k, term: EqTerm::Aux(a) }));
    solve_frames_named(&eqs, rules, names)
}

/// The equation a frame set aside for a later system was given.
pub fn deferred_body(name: u32) -> Option<InferredType> {
    DEFERRED.with(|d| d.borrow().get(&name).cloned())
}

/// The unknowns of the system of frame `name`: those `body` reaches, and
/// the live unknowns that hold the system and name nothing outside it.
///
/// The candidates are the holders of the seed (the frame and what its body
/// reaches), to any depth. One survives when every name it holds is a seed,
/// a surviving candidate, or closed (`AuxTable::closed`). A name that is
/// none of the first two holds no seed at any depth, or it would be a
/// candidate, so whether it is closed is a fact of the tables alone, the
/// same for every frame: it is kept between calls, and each call walks its
/// own candidates only. Proved the same set as walking every unknown the
/// candidates reach: formalisms `Solver/Kept.lean`.
pub fn system(name: u32, body: &InferredType) -> Vec<u32> {
    type Set = std::collections::HashSet<u32, crate::solver::FixedState>;
    type Map<V> = HashMap<u32, V, crate::solver::FixedState>;
    let reached: Set = aux_reached(body).into_iter().collect();
    AUX.with(|a| {
        DEFERRED.with(|d| {
            let (mut a, mut d) = (a.borrow_mut(), d.borrow_mut());
            let mut changed = a.holds.take_changed();
            changed.extend(d.holds.take_changed());
            let mut closed = std::mem::take(&mut a.closed);
            let (aux, deferred) = (&a.holds, &d.holds);
            let holders_of = |n: u32, out: &mut Vec<u32>| {
                out.extend(aux.holders(n));
                out.extend(deferred.holders(n));
            };
            let names_of = |k: u32| aux.names(k).or_else(|| deferred.names(k));
            let mut buf = Vec::new();
            // What is kept of an unknown whose names moved is dropped, and
            // of every holder of it to any depth. A holder with nothing
            // kept has nothing kept above it either: an answer is kept for
            // an unknown together with all it holds.
            let mut stack: Vec<u32> = Vec::new();
            for k in changed {
                if closed.is_empty() {
                    break;
                }
                closed.remove(&k);
                stack.push(k);
                while let Some(x) = stack.pop() {
                    buf.clear();
                    holders_of(x, &mut buf);
                    for &h in &buf {
                        if closed.remove(&h).is_some() {
                            stack.push(h);
                        }
                    }
                }
            }
            let seed = |n: &u32| *n == name || reached.contains(n);
            let mut up: Vec<u32> = Vec::new();
            let mut in_up = Set::default();
            let mut stack: Vec<u32> = std::iter::once(name).chain(reached.iter().copied()).collect();
            while let Some(n) = stack.pop() {
                buf.clear();
                holders_of(n, &mut buf);
                for &k in &buf {
                    if !reached.contains(&k) && in_up.insert(k) {
                        up.push(k);
                        stack.push(k);
                    }
                }
            }
            // Strike from `part` each member with no names or with a name
            // that fails, then each that names a struck one.
            let strike = |part: &Map<&[u32]>, fails: &mut dyn FnMut(u32) -> Option<bool>| -> Set {
                let mut rev: Map<Vec<u32>> = Map::default();
                let mut struck: Vec<u32> = Vec::new();
                for (k, ns) in part {
                    let mut bad = ns.is_empty();
                    for m in *ns {
                        match fails(*m) {
                            Some(f) => bad |= f,
                            None => rev.entry(*m).or_default().push(*k),
                        }
                    }
                    if bad {
                        struck.push(*k);
                    }
                }
                let mut out = Set::default();
                while let Some(k) = struck.pop() {
                    if out.insert(k) {
                        struck.extend(rev.get(&k).into_iter().flatten().copied());
                    }
                }
                out
            };
            // Whether `n`, no seed and no candidate, is closed: answered
            // for it and all it holds at once, and kept.
            let close = |n: u32, closed: &mut Map<bool>| -> bool {
                if let Some(&c) = closed.get(&n) {
                    return c;
                }
                let mut part: Map<&[u32]> = Map::default();
                let mut stack = vec![n];
                while let Some(k) = stack.pop() {
                    if part.contains_key(&k) || closed.contains_key(&k) {
                        continue;
                    }
                    let ns = names_of(k).unwrap_or_default();
                    part.insert(k, ns);
                    stack.extend(ns.iter().copied());
                }
                let out = strike(&part, &mut |m| closed.get(&m).map(|c| !c));
                for k in part.keys() {
                    closed.insert(*k, !out.contains(k));
                }
                !out.contains(&n)
            };
            let part: Map<&[u32]> = up.iter().map(|k| (*k, names_of(*k).unwrap_or_default())).collect();
            let out = strike(&part, &mut |m| match (seed(&m), in_up.contains(&m)) {
                (true, _) => Some(false),
                (false, true) => None,
                (false, false) => Some(!close(m, &mut closed)),
            });
            // Of the surviving candidates, those that hold the system,
            // closed upward.
            let mut inside: Set = reached.clone();
            let mut stack: Vec<u32> = std::iter::once(name).chain(reached.iter().copied()).collect();
            while let Some(n) = stack.pop() {
                buf.clear();
                holders_of(n, &mut buf);
                for &k in &buf {
                    if in_up.contains(&k) && !out.contains(&k) && inside.insert(k) {
                        stack.push(k);
                    }
                }
            }
            a.closed = closed;
            let mut v: Vec<u32> = inside.into_iter().collect();
            v.sort_unstable();
            v
        })
    })
}

/// The live unknowns whose equation names `n` (who holds whom).
fn holders_of(n: u32, out: &mut Vec<u32>) {
    AUX.with(|a| out.extend(a.borrow().holds.holders(n)));
    DEFERRED.with(|d| out.extend(d.borrow().holds.holders(n)));
}

/// The live aux unknowns that hold `name` (directly or through other aux).
pub fn aux_holding(name: u32) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut stack = vec![name];
    let mut buf = Vec::new();
    while let Some(n) = stack.pop() {
        buf.clear();
        holders_of(n, &mut buf);
        for &k in &buf {
            if seen.insert(k) {
                out.push(k);
                stack.push(k);
            }
        }
    }
    out.sort_unstable();
    out
}

/// A fresh aux name holding `aux` as it is: a stored system's equation,
/// read back under a name of this query's own (`stored::load`).
pub(crate) fn adopt_aux(aux: Aux) -> u32 {
    let name = AUX_NEXT.with(|n| {
        let v = n.get();
        n.set(if v == u32::MAX { AUX_BASE } else { v + 1 });
        v
    });
    AUX.with(|a| a.borrow_mut().insert(name, aux));
    name
}

/// Replace the equation of aux `name` (its names read back in place).
pub(crate) fn set_aux(name: u32, aux: Aux) {
    AUX.with(|a| a.borrow_mut().insert(name, aux));
}

/// The aux unknowns a system solved are gone with it.
pub fn forget_aux(names: &[u32]) {
    AUX.with(|a| {
        let mut a = a.borrow_mut();
        for n in names {
            a.remove(n);
        }
    });
    DEFERRED.with(|d| {
        let mut d = d.borrow_mut();
        for n in names {
            d.remove(n);
        }
    });
    REREAD.with(|r| {
        let mut r = r.borrow_mut();
        for n in names {
            r.remove(n);
        }
    });
}

/// A system as a value: each equation's term with its closed parts held as
/// the engine's values, its unknowns numbered by position. A pure function
/// of the equations, so two systems that lower alike are one key, under
/// whatever names the engine gave their passes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SysKey {
    rules: LangRules,
    /// Each equation's term, and whether it is an aux unknown's.
    eqs: Vec<(KTerm, bool)>,
}

impl From<Unlowered> for Unspelled {
    fn from(u: Unlowered) -> Unspelled {
        match u {
            Unlowered::Copy => Unspelled::Copy,
            Unlowered::Foreign(p) => Unspelled::Foreign(p),
        }
    }
}

/// An engine write's hops as the solver lays them (`replaces` closing the
/// path, as `lay_closed` reads one).
fn write_path(hops: &[crate::model::file_analysis::WriteKey], replaces: bool) -> Vec<crate::solver::graph::Step> {
    write_path_spelled(hops, replaces).0
}

/// `write_path`, and whether every hop has a spelling of its own (one the
/// solver has none for is laid as a write of anything).
fn write_path_spelled(hops: &[crate::model::file_analysis::WriteKey], replaces: bool) -> (Vec<crate::solver::graph::Step>, bool) {
    let mut spelled = true;
    let mut path = Vec::with_capacity(hops.len() + 1);
    for h in hops {
        let (hop, own) = crate::model::file_analysis::solver_write_hop(h);
        spelled &= own;
        path.push(crate::solver::graph::Step::W(hop));
    }
    if replaces {
        path.push(crate::solver::graph::Step::W(crate::solver::graph::Hop::Replaces));
    }
    (path, spelled)
}

impl SysKey {
    /// The system of `eqs` (`lab/IR.md`: one SCC of every equation).
    pub fn of(eqs: &[Equation<'_>], rules: LangRules) -> Result<SysKey, Unspelled> {
        use crate::model::file_analysis::SolverConst as C;
        use crate::solver::graph::{Guard, PStep, Step};
        let names: HashMap<u32, u32> = eqs.iter().enumerate().map(|(i, e)| (e.name, i as u32)).collect();
        let mut k = Keyer::new(&names);
        let mut out = Vec::with_capacity(eqs.len());
        for e in eqs {
            let (term, aux) = match e.term {
                EqTerm::Body(t) => (k.term(t)?, false),
                EqTerm::Aux(a) => {
                    let base = k.term(&a.base)?;
                    let term = match &a.op {
                        AuxOp::Extend { hops, value, replaces } => {
                            let path = write_path(hops, *replaces);
                            let value = match value {
                                Some(v) => k.term(v)?,
                                None => KTerm::Const(C::NoValue),
                            };
                            KTerm::Extend(Box::new(base), path, Box::new(value))
                        }
                        AuxOp::Project(step) => {
                            KTerm::Read(Box::new(base), vec![Step::P(crate::model::file_analysis::projection_step(step))])
                        }
                        AuxOp::Relay { writes } => {
                            let me = k.term(&InferredType::pending(e.name, None))?;
                            let mut arms = vec![base];
                            for (hops, value) in writes {
                                let value = match value {
                                    Some(v) => k.term(v)?,
                                    None => KTerm::Const(C::NoValue),
                                };
                                arms.push(KTerm::Extend(Box::new(me.clone()), write_path(hops, false), Box::new(value)));
                            }
                            KTerm::Join(arms)
                        }
                        AuxOp::Reference { hash } => KTerm::Read(Box::new(base), vec![Step::P(PStep::Reference(*hash))]),
                        AuxOp::Send(call) => {
                            let mut arms = Vec::new();
                            for (on, ret) in &call.cases {
                                // A call the engine answers nothing for may
                                // answer anything: the top, never the bottom.
                                let then = k.term(ret.as_ref().unwrap_or(&InferredType::Unknown))?;
                                let guard = match on {
                                    Receiver::Whole(atom) => Guard::Atom(atom.clone()),
                                    Receiver::Class(class) => Guard::Isa(class.clone()),
                                };
                                arms.push(KTerm::When(Box::new(base.clone()), guard, Box::new(then)));
                            }
                            arms.push(KTerm::When(Box::new(base), Guard::Open, Box::new(KTerm::Value(InferredType::Unknown))));
                            KTerm::Join(arms)
                        }
                        // A question nobody answered yet may answer anything.
                        AuxOp::Ask(ask) => k.term(ask.answer.as_ref().unwrap_or(&InferredType::Unknown))?,
                    };
                    (term, true)
                }
            };
            out.push((term, aux));
        }
        Ok(SysKey { rules, eqs: out })
    }

    /// Type nodes the key holds.
    fn nodes(&self) -> u64 {
        self.eqs.iter().map(|(t, _)| t.nodes()).sum()
    }

    /// A lazy right side is named by its number in this query's table, so
    /// a system holding one is this query's alone: never kept for another.
    fn holds_lazy(&self) -> bool {
        self.eqs.iter().any(|(t, _)| t.holds_lazy())
    }

    /// The system solved: every unknown's answer by its position, the work
    /// charged to the asker's query (`Store::charge`).
    fn run(&self) -> Result<Vec<(u32, Option<Ty>)>, ir::Refusal> {
        use crate::solver::solve::{solve_system, Solver, System};
        let cfg = crate::solver::graph::SolveConfig { rules: self.rules, ..crate::solver::graph::SolveConfig::new(&crate::model::file_analysis::SOLVER_RULES) };
        let mut store = crate::solver::graph::Store::with_config(cfg);
        let mut sys = System::default();
        let mut labels = HashMap::new();
        {
            let mut lower = Lower::new(&mut store);
            for (i, (t, aux)) in self.eqs.iter().enumerate() {
                let i = i as u32;
                sys.unknowns.push(i);
                sys.rank.insert(i, i as usize);
                labels.insert(i, if *aux { format!("aux{i}") } else { format!("frame{i}") });
                sys.eqs.insert(i, lower.term(t));
            }
            if lower.refused {
                return Err(ir::Refusal::Refused("a value with no spelling".into()));
            }
        }
        let mut solver = Solver::new(&mut store);
        solver.labels = labels;
        let sol = solve_system(&mut solver, &sys, None);
        drop(solver);
        if store.spent() {
            return Err(ir::Refusal::Spent);
        }
        // Each equation is asked, then every unknown printed as the value
        // of its own root (what names a def of a recursion it is). The asks
        // print first, as the lab's runner prints them, so where a print
        // budget cuts lands alike.
        let n = self.eqs.len();
        let root = |x: u32| sol.get(&x).copied().unwrap_or(store.unknown);
        let mut roots: Vec<N> = (0..n as u32).map(root).collect();
        roots.extend(sys.unknowns.iter().map(|&x| root(x)));
        let mut tags: Vec<Option<u32>> = vec![None; n];
        tags.extend(sys.unknowns.iter().map(|&x| Some(x)));
        let mut tys = store.finalize_tagged(&roots, &tags);
        // printing settles what the asks made, which the budget may stop
        if store.spent() {
            return Err(ir::Refusal::Spent);
        }
        let every = tys.split_off(n);
        Ok(sys.unknowns.iter().copied().zip(every).collect())
    }
}

/// A write on a value no unknown names, laid by the solver's write
/// (`graph.rs` `write_one`): the one write, so the registry and the solver
/// never spell one write two ways. `None` where either side holds a name
/// (the solver takes it as an aux term) or has no spelling.
// TODO(list-join-spelling): a splice onto an exact list joins differently on
// the two sides: `unshift @paths, @$extra` onto `qw(...)` (6 entries) is a
// union of two exact lists here and a layout `[1, 6]` in the registry's
// join, so the two answers are incomparable. Rule: one list join, the
// solver's. Owner: the solver port thread.
pub fn write_closed(
    base: &InferredType,
    hops: &[crate::model::file_analysis::WriteKey],
    value: Option<&InferredType>,
    replaces: bool,
    order: &dyn crate::model::file_analysis::TypeOrder,
) -> Closed {
    if !base.passes_named().is_empty() || value.is_some_and(|v| !v.passes_named().is_empty()) {
        return Closed::Declined;
    }
    // A splice adds the values of the list it is given (`splice` and
    // `array_splice`'s inserted list), as the registry reads them.
    // TODO(insert-of-a-reference): Perl's `splice @a, 1, 0, [1, 2]` inserts
    // one reference (the builder hands one value per argument), PHP's
    // `array_splice($a, 1, 0, ['x'])` inserts the array's elements; both
    // sides spread a reference here. Rule: the edit says which it adds (the
    // pack's capture, as `Extend` does), and the solver's `Hop::Insert`
    // spreads only a list of values. Owner: the solver port thread.
    let spread;
    let value = match (hops.last(), value) {
        (Some(crate::model::file_analysis::WriteKey::Insert), Some(v)) => {
            spread = v.dereferenced(false);
            spread.as_ref().or(Some(v))
        }
        (_, v) => v,
    };
    // The solver holds a value as a tree, so a value the registry holds
    // shared (literals each holding the one before twice) unfolds as 2^n on
    // the way in and again on the way out; past a bound that write stays the
    // registry's.
    // TODO(shared-print): take and print shared lists as the wire's `Ref`s
    // so a shared value is one node. Owner: the solver port thread.
    // Sized before the wire is made: making it is the cost the bound saves.
    let size = base.expanded_nodes().saturating_add(value.map_or(0, InferredType::expanded_nodes));
    if size > WRITE_SIZE_BOUND as u64 {
        crate::util::ghost_stats::count("extend.native_too_big");
        return Closed::Declined;
    }
    let rules = lang_rules(order);
    // A write is a function of its four inputs and the language's rule, and
    // a value written once is written again at every read that lays it: the
    // solve memo keeps the answer by the inputs themselves, so a write laid
    // before costs a hash of them, never the wire.
    lay_closed(base, value, hops, replaces, rules)
}

/// The asker's language rules as the solver reads them: the one
/// derivation, so a solve and a closed write never read two.
pub fn lang_rules(order: &dyn crate::model::file_analysis::TypeOrder) -> LangRules {
    LangRules::of(order)
}

/// What `write_closed` did with a write.
pub enum Closed {
    /// The solver laid it.
    Laid(InferredType),
    /// The write looks into these right sides nobody has typed yet (by
    /// their spelling, `opaque_text`). A lazy right side is an opaque atom
    /// to the solver, and a write into one reads it open (`lazy_opened`),
    /// so the write is exact only once each is typed: the registry types
    /// them and writes again (`registry::typed_for_write`).
    Lazy(Vec<String>),
    /// The registry's rule lays it.
    Declined,
}

/// Types a right side put off (`LazyRhs`) for a write that looks into it
/// (`Closed::Lazy`): the asker's chase forcing it.
pub type TypeLazy<'a> = &'a mut dyn FnMut(&crate::model::witnesses::LazyRhs) -> InferredType;

/// The right side `x` is, where it is one of `names` (`Closed::Lazy`).
pub fn lazy_named<'t>(x: &'t InferredType, names: &[String]) -> Option<&'t crate::model::witnesses::LazyRhs> {
    match x {
        InferredType::Lazy(l) if crate::model::file_analysis::opaque_text(x).is_some_and(|t| names.contains(&t)) => Some(l),
        _ => None,
    }
}

/// `write_closed`'s write, laid by the solver.
fn lay_closed(base: &InferredType, value: Option<&InferredType>, hops: &[crate::model::file_analysis::WriteKey], replaces: bool, rules: LangRules) -> Closed {
    let (path, spelled) = write_path_spelled(hops, replaces);
    // The solver lays a write it has no hop for as a write of anything
    // (`solver_write_hop`); the registry keeps its own rule there.
    if !spelled {
        crate::util::ghost_stats::count("extend.native_unspelled");
        return Closed::Declined;
    }
    // The write widens nothing: the registry's join folds the answer
    // (`in_registry_spelling`) and widens it by its own rule and mode. A
    // print the budget cuts would lose what the registry holds whole, so that
    // write stays the registry's.
    use crate::model::file_analysis::printed_size;
    let budget = printed_size(base) + value.map_or(0, printed_size) + path.len() + crate::solver::graph::PRINT_BUDGET;
    let cfg = crate::solver::graph::SolveConfig { width_cap: usize::MAX, rules, ..crate::solver::graph::SolveConfig::new(&crate::model::file_analysis::SOLVER_RULES) };
    use crate::solver::value::store::{charge, ValueStores, Written};
    let written = crate::model::witnesses::registry::with_scope_held(|stores: &mut ValueStores<crate::model::file_analysis::EngineKinds>| stores.with(cfg, |store| store.write(base, path, value, budget)));
    let out = match written {
        Written::Value(v) => v,
        Written::Refused => return Closed::Declined,
        Written::Lazy(names) => return Closed::Lazy(names),
        Written::Cut => {
            crate::util::ghost_stats::count("extend.native_print_cut");
            return Closed::Declined;
        }
    };
    charge(&[base].into_iter().chain(value).collect::<Vec<_>>(), out.as_ref());
    out.map_or(Closed::Declined, Closed::Laid)
}

/// Type nodes (`InferredType::expanded_nodes`) a closed write may take in
/// (`write_closed`).
const WRITE_SIZE_BOUND: usize = 1 << 14;

/// The least solution of the frames' equations, per frame name, as engine
/// types. `None` for a frame is the bottom (no value: the frame never ends).
pub fn solve_frames(eqs: &[Equation<'_>], rules: LangRules) -> Result<Vec<(u32, Option<InferredType>)>, Unspelled> {
    solve_frames_named(eqs, rules, &|_| None)
}

/// What names unknown `name`: its own name, or, for a write on a value held
/// by name, the name of that value (`$n` after `$n->{tail} = $n` is `$n`).
fn unknown_name(name: u32, names: &dyn Fn(u32) -> Option<DefName>) -> Option<DefName> {
    let mut at = name;
    // A chain of writes on one value; bounded, as every aux was minted on
    // an older name.
    for _ in 0..64 {
        if let Some(n) = names(at) {
            return Some(n);
        }
        match aux_of(at) {
            Some(Aux { base: InferredType::Pending { pass, so_far: None, part }, op: AuxOp::Extend { .. } }) if part.is_empty() => at = pass,
            _ => return None,
        }
    }
    None
}

/// One name for a def that is the value of several unknowns, agreeing as
/// the engine's own recursions do: one text keeps a site only while every
/// unknown gives the same one, and two texts name nothing.
fn agreed_name(of: &[u32], eqs: &[Equation<'_>], names: &dyn Fn(u32) -> Option<DefName>) -> Option<DefName> {
    let mut agreed: Option<DefName> = None;
    for &i in of {
        let Some(n) = eqs.get(i as usize).and_then(|e| unknown_name(e.name, names)) else { continue };
        match &mut agreed {
            None => agreed = Some(n),
            Some(a) if a.name != n.name => return None,
            Some(a) if a.site != n.site => a.site = None,
            Some(_) => {}
        }
    }
    agreed
}

pub fn solve_frames_named(eqs: &[Equation<'_>], rules: LangRules, names: &dyn Fn(u32) -> Option<DefName>) -> Result<Vec<(u32, Option<InferredType>)>, Unspelled> {
    let key = crate::util::ghost_stats::timed("solver.key", || SysKey::of(eqs, rules))?;
    if crate::util::ghost_stats::enabled() {
        // the same system solved again (a memo the queries miss)
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(&key, &mut h);
        crate::util::ghost_stats::count_distinct("solver.systems_distinct", &std::hash::Hasher::finish(&h).to_string());
        crate::util::ghost_stats::count_by("solver.system_equations", eqs.len() as u64);
    }
    // Charged whether or not the memo holds the answer: a hit costs what
    // the solve it stands for did, as every shared answer charges.
    crate::util::query_budget::charge_work(eqs.len() as u64);
    let every = solve_memo::solved(eqs.len(), &key, || {
        crate::util::ghost_stats::timed("solver.run", || key.run()).map_err(|r| match r {
            ir::Refusal::Refused(m) => Unspelled::Refused(m),
            ir::Refusal::Spent => {
                crate::util::ghost_stats::count("solver.spent");
                Unspelled::Spent
            }
        })
    })?;
    let by_id: HashMap<u32, Option<Ty>> = every.iter().cloned().collect();
    Ok(eqs
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let name_of = |of: &[u32]| agreed_name(of, eqs, names);
            (e.name, by_id.get(&(i as u32)).cloned().flatten().and_then(|t| t.to_inferred_named(Some(&name_of))))
        })
        .collect())
}

/// Systems solved by their equations alone. A system is a pure function of
/// its key (`SysKey`), which names its unknowns by position, never by the
/// engine's names for them; the same body asked under keys it does not read is the same system under
/// other names (openfoodfacts: one 187-unknown hash system solved 8 times).
/// Only systems big enough to cost more than the key does are kept; the
/// keys' bytes are capped and the memo starts afresh past the cap.
mod solve_memo {
    use super::*;
    use std::sync::{Arc, Mutex, OnceLock};

    const MIN_EQUATIONS: usize = 16;
    const MAX_KEY_BYTES: usize = 64 << 20;

    type Every = Arc<Vec<(u32, Option<Ty>)>>;

    /// What a solve charged its query's meter, work and bytes
    /// (`Store::charge`): a hit charges it again, so where a query is cut
    /// never turns on whether another query solved the system first.
    type Charged = crate::util::query_budget::Cost;

    #[derive(Default)]
    struct Memo {
        solved: HashMap<SysKey, (Every, Charged)>,
        bytes: usize,
    }

    /// A hit's charge, replayed where the query can pay it; where it cannot,
    /// the hit is no hit and the solve runs, stopping where a cold one does
    /// (`query_budget::affords`).
    fn replay(c: Charged) -> bool {
        if !crate::util::query_budget::affords(c) {
            return false;
        }
        crate::util::query_budget::charge(c);
        true
    }

    fn memo() -> Option<&'static Mutex<Memo>> {
        static ON: OnceLock<Mutex<Memo>> = OnceLock::new();
        Some(ON.get_or_init(Mutex::default))
    }

    pub(super) fn solved(equations: usize, k: &SysKey, solve: impl FnOnce() -> Result<Vec<(u32, Option<Ty>)>, Unspelled>) -> Result<Every, Unspelled> {
        let Some(m) = memo().filter(|_| equations >= MIN_EQUATIONS && !k.holds_lazy()) else { return solve().map(Arc::new) };
        let hit = m.lock().unwrap_or_else(|e| e.into_inner()).solved.get(k).cloned();
        if let Some((e, _)) = hit.filter(|(_, cost)| replay(*cost)) {
            crate::util::ghost_stats::count("solver.memo.hit");
            return Ok(e);
        }
        crate::util::ghost_stats::count("solver.memo.miss");
        let (e, cost) = crate::util::query_budget::measure(solve);
        let e = Arc::new(e?);
        // Outside a query nothing is charged, so the charge a hit replays is unknown.
        if !crate::util::query_budget::metering() {
            return Ok(e);
        }
        // A type node held in a key: about a key string and a slot.
        let held = (k.nodes() as usize).saturating_mul(48);
        let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
        if g.bytes + held > MAX_KEY_BYTES {
            *g = Memo::default();
        }
        g.bytes += held;
        g.solved.insert(k.clone(), (Arc::clone(&e), cost));
        Ok(e)
    }
}

/// How two engine answers compare in the solver's order (by meaning).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compared {
    Same,
    Wider,
    Narrower,
    Apart,
    /// One side has no spelling in the solver's types.
    Unspelled,
}

/// `a` against `b`: `Wider` when `a` sits above `b`.
pub fn compare(a: &InferredType, b: &InferredType) -> Compared {
    let mut s = crate::solver::graph::Store::new(&crate::model::file_analysis::SOLVER_RULES);
    let (x, y) = {
        let mut lower = Lower::new(&mut s);
        let xy = (lower.closed(a), lower.closed(b));
        if lower.refused {
            return Compared::Unspelled;
        }
        xy
    };
    match (s.le(x, y), s.le(y, x)) {
        (true, true) => Compared::Same,
        (false, true) => Compared::Wider,
        (true, false) => Compared::Narrower,
        (false, false) => Compared::Apart,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn ty(v: Value) -> InferredType {
        serde_json::from_value(v).expect("an engine type")
    }

    fn hold(pass: u32) -> Value {
        json!({ "Pending": { "pass": pass, "so_far": null, "part": [] } })
    }

    /// `my $n = 'a'; $n = [$n] while ...;` closes as a list nested in itself
    /// or the string: the least solution, not a depth the rounds stopped at.
    #[test]
    fn a_frame_holding_itself_solves_to_its_least_value() {
        let t = ty(json!({ "Union": ["String", { "Sequence": { "form": 0, "layout": null, "slots": { "Def": [hold(7)] } } }] }));
        let out = solve_frames(&[Equation { name: 7, term: EqTerm::Body(&t) }], LangRules::PERL).expect("spelled");
        let (name, v) = &out[0];
        assert_eq!(*name, 7);
        let v = v.as_ref().expect("a value");
        assert!(format!("{v:?}").contains("String"), "{v:?}");
    }

    /// A question ends with nothing set aside.
    fn take_back(frames: &[u32]) {
        DEFERRED.with(|d| frames.iter().for_each(|k| drop(d.borrow_mut().remove(k))));
    }

    fn holding(passes: &[u32]) -> InferredType {
        ty(json!({ "Union": passes.iter().map(|p| hold(*p)).collect::<Vec<_>>() }))
    }

    /// Frame 10 holds frame 7 and a ring of two frames beside it. Whether
    /// the ring is closed is kept between systems, so each write to it has
    /// to reach the next `system(7)`: a name of an open frame added to the
    /// ring takes 10 out, and that frame set aside puts it back.
    #[test]
    fn a_system_follows_a_write_to_what_its_holders_hold() {
        let _scope = Scope::enter();
        defer_frame(10, holding(&[7, 11]));
        defer_frame(11, holding(&[12]));
        defer_frame(12, holding(&[11]));
        assert_eq!(system(7, &InferredType::String), vec![10]);
        defer_frame(12, holding(&[11, 3]));
        assert_eq!(system(7, &InferredType::String), Vec::<u32>::new());
        defer_frame(3, holding(&[12]));
        assert_eq!(system(7, &InferredType::String), vec![10]);
        // Two writes before one read: the ring loses a member and a holder
        // of the system gains a name.
        DEFERRED.with(|d| d.borrow_mut().remove(&3));
        defer_frame(13, holding(&[7]));
        assert_eq!(system(7, &InferredType::String), vec![13]);
        take_back(&[10, 11, 12, 13]);
    }

    /// The frame asked for is given: one set aside that names a frame still
    /// open is no reason to strike what holds it.
    #[test]
    fn the_frame_of_a_system_is_never_struck_from_it() {
        let _scope = Scope::enter();
        defer_frame(5, holding(&[2]));
        defer_frame(6, holding(&[5]));
        assert_eq!(system(5, &InferredType::String), vec![6]);
        take_back(&[5, 6]);
    }

    #[test]
    fn a_hold_of_a_frame_outside_the_system_is_refused() {
        let t = ty(json!({ "Union": ["String", hold(3)] }));
        assert_eq!(solve_frames(&[Equation { name: 7, term: EqTerm::Body(&t) }], LangRules::PERL).err(), Some(Unspelled::Foreign(3)));
    }

    fn send_on(base: InferredType, args: Vec<InferredType>) -> InferredType {
        let call = SendCall {
            site: tree_sitter::Point::default(),
            callee: crate::model::witnesses::Callee::Method { name: "m".into(), lookup: crate::model::witnesses::Lookup::Receiver, constructs: false },
            args: crate::model::witnesses::reducers::PassedArgs::from_places(args, None),
            exact: true,
            demand: crate::model::witnesses::reducers::Handed { demand: None, forwarded: false },
            home: SendHome::Index,
            cases: Vec::new(),
        };
        mint_aux(base, AuxOp::Send(Box::new(call)))
    }

    fn classes(r: &Receivers) -> Vec<String> {
        r.keys().map(|k| k.text().to_string()).collect()
    }

    fn pass_of(t: &InferredType) -> u32 {
        match t {
            InferredType::Pending { pass, .. } => *pass,
            other => panic!("not a hold: {other:?}"),
        }
    }

    /// `$c->_copy($y)` beside `$x->badd(...)` in one system: each call is
    /// dispatched on the receivers its own receiver can be, never on the
    /// other call's, nor on an argument (the solver reads a case only where
    /// the receiver is that class).
    #[test]
    fn a_call_is_dispatched_only_on_what_its_own_receiver_can_be() {
        let _scope = Scope::enter();
        let a = send_on(InferredType::ClassName("Calc".into()), vec![InferredType::ClassName("Arg".into())]);
        let b = send_on(InferredType::ClassName("BigFloat".into()), vec![]);
        assert_eq!(classes(&send_receivers(pass_of(&a), None, &|_| None)), vec!["Calc"]);
        assert_eq!(classes(&send_receivers(pass_of(&b), None, &|_| None)), vec!["BigFloat"]);
        // A receiver read through an operation and through the frame being
        // solved (`$x = $x->m` round a loop) is reached through their terms;
        // a case filled so far adds what it answers.
        let frame = 7;
        let body = ty(json!({ "Union": [{ "ClassName": "Loop" }, hold(frame)] }));
        let c = send_on(InferredType::pending(frame, None), vec![]);
        assert_eq!(classes(&send_receivers(pass_of(&c), Some((frame, &body)), &|_| None)), vec!["Loop"]);
        // `$x->m->n`: `n`'s receiver is what `m` answers, not `m`'s receiver.
        let d = send_on(c.clone(), vec![]);
        assert!(send_receivers(pass_of(&d), Some((frame, &body)), &|_| None).is_empty());
        let filling = |k: u32| (k == pass_of(&c)).then(|| vec![InferredType::ClassName("Answer".into())]);
        assert_eq!(classes(&send_receivers(pass_of(&d), Some((frame, &body)), &filling)), vec!["Answer"]);
        forget_aux(&[pass_of(&a), pass_of(&b), pass_of(&c), pass_of(&d)]);
    }

    #[test]
    fn two_frames_holding_each_other_solve_jointly() {
        let a = ty(json!({ "Union": ["Numeric", hold(2)] }));
        let b = ty(json!({ "Union": ["String", hold(1)] }));
        let out = solve_frames(&[Equation { name: 1, term: EqTerm::Body(&a) }, Equation { name: 2, term: EqTerm::Body(&b) }], LangRules::PERL).expect("spelled");
        assert_eq!(out[0].1, out[1].1, "{out:?}");
    }
}

