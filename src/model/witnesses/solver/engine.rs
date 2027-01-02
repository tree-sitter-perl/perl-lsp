//! The engine's side of the solver: a cycle's equations, spelled as the
//! engine holds them (each frame's answer with the frames it waited on held
//! by name, `InferredType::Pending`), turned into the solver's terms, solved,
//! and read back as engine types.
//!
//! A frame's equation is its body chased once: a hold of a frame by name is
//! that frame's unknown, and the join and the wrappers are the solver's
//! operators.

pub use crate::solver::graph::LangRules;
use super::reach::Reach;
use crate::model::witnesses::Lands;
use crate::solver::solve::Refusal;
use crate::solver::graph::N;
use crate::model::file_analysis::{DefName, GoesBy, InferredType, KTerm, Keyer, Lower, TypeOrder, Unlowered};
use crate::solver::{HashMap, HashSet};

/// Why a system could not be spelled as the solver's terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unspelled {
    /// A hold names a frame outside the system.
    Foreign(u32),
    /// The solver refused the system (its message).
    Refused(String),
    /// The query's budget ran out while the system settled.
    Spent,
    /// The solve looked into right sides nobody has typed yet, by their
    /// spelling (`Untyped::Refused`): typed, the system is solved again.
    Lazy(Vec<String>),
}

/// What a solve that looks into a right side nobody has typed (`LazyRhs`)
/// answers: the asker types it first, or no query is open to type it in and
/// it stands for anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Untyped {
    Refused,
    Anything,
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

impl<'a> EqTerm<'a> {
    /// Every value the equation holds.
    fn values(self) -> Vec<&'a InferredType> {
        match self {
            EqTerm::Body(t) => vec![t],
            EqTerm::Aux(a) => aux_terms(a),
        }
    }
}

/// An operation the chase met on a value it holds only by name (a frame
/// still being solved): the write or the read as a term, under a fresh
/// unknown of its own that the reader holds by name (`lab/IR.md` aux
/// unknowns). Never dropped, never guessed: the solver applies it.
#[derive(Debug, Clone, PartialEq)]
pub struct Aux {
    pub base: InferredType,
    pub op: AuxOp,
}

impl AuxOp {
    /// The read `step` makes of a base the solver holds by name.
    pub fn read(step: crate::model::witnesses::ProjectionStep) -> AuxOp {
        match step.asks_the_class() {
            true => AuxOp::Member(Box::new(MemberRead { step, cases: Cases::new() })),
            false => AuxOp::Project(step),
        }
    }

    /// What each receiver answers, for an operation dispatched on its base.
    pub fn cases(&self) -> Option<&Cases> {
        match self {
            AuxOp::Send(call) => Some(&call.cases),
            AuxOp::Member(read) => Some(&read.cases),
            AuxOp::Blessed(made) => Some(&made.cases),
            AuxOp::Extend { .. } | AuxOp::Project(_) | AuxOp::Reference { .. } | AuxOp::Ask(_) | AuxOp::Relay { .. } | AuxOp::Opened { .. } | AuxOp::When { .. } | AuxOp::Settled(_) => None,
        }
    }

    fn cases_mut(&mut self) -> Option<&mut Cases> {
        match self {
            AuxOp::Send(call) => Some(&mut call.cases),
            AuxOp::Member(read) => Some(&mut read.cases),
            AuxOp::Blessed(made) => Some(&mut made.cases),
            AuxOp::Extend { .. } | AuxOp::Project(_) | AuxOp::Reference { .. } | AuxOp::Ask(_) | AuxOp::Relay { .. } | AuxOp::Opened { .. } | AuxOp::When { .. } | AuxOp::Settled(_) => None,
        }
    }

    /// Whether applying it twice is applying it once: a write of nothing
    /// typed at a key nothing names, or what a use leaves of the value (a
    /// meet with what the use needs).
    fn once_is_enough(&self) -> bool {
        use crate::model::file_analysis::WriteKey;
        match self {
            AuxOp::Extend { hops, value: None, how: Lands { replaces: false, .. } } => hops.iter().all(|h| matches!(h, WriteKey::Unknown | WriteKey::AnyKey | WriteKey::AnyIndex)),
            AuxOp::Project(step) => matches!(step, crate::model::witnesses::ProjectionStep::Admits(_) | crate::model::witnesses::ProjectionStep::Compared(_)),
            AuxOp::Extend { .. } | AuxOp::Member(_) | AuxOp::Blessed(_) | AuxOp::Send(_) | AuxOp::Reference { .. } | AuxOp::Ask(_) | AuxOp::Relay { .. } | AuxOp::Opened { .. } | AuxOp::When { .. } | AuxOp::Settled(_) => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AuxOp {
    /// `extend_in_place(base, hops, value, how)`.
    Extend { hops: Vec<crate::model::file_analysis::WriteKey>, value: Option<InferredType>, how: Lands },
    /// A `Projected` step read out of the base.
    Project(crate::model::witnesses::ProjectionStep),
    /// A part read that a class answers through its members
    /// (`ProjectionStep::asks_the_class`): what each class the base may be
    /// answers (`MemberRead::cases`), joined with what its other arms hold.
    Member(Box<MemberRead>),
    /// A method call on the base as receiver: what each class the receiver
    /// may be answers (`SendCall::cases`), and the top where the receiver
    /// may be a value no case names (`Guard::Uncased`).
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
    /// Escapes of the base's parts, each of which may have run, any number
    /// of times and in any order: the least `S` with `S = base ⊔ ⋃ open(S, e)`
    /// (`registry::opened_by`).
    Opened { by: Escapes },
    /// `value` where the base may be as `holds` says, nothing where it can't:
    /// a slot write whose object the solver holds by name, read as the slot
    /// of a class, or an arm a test of a list's length guards
    /// (`WitnessPayload::Tested`).
    When { holds: crate::model::witnesses::Holds, value: InferredType },
    /// The base, the answer of a method called on an object of a class, with
    /// that object in the place of the invocant it ran under
    /// (`registry::settle_self`).
    Settled(Box<SettledOn>),
    /// An object of the base's class, with what its constructor put in it:
    /// what each class the base may be makes of that (`BlessedAs::cases`).
    Blessed(Box<BlessedAs>),
}

/// What puts the caller's object back into a method's answer.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct SettledOn {
    /// The class whose invocant the method ran under.
    pub own: String,
    /// The object it was called on.
    pub object: InferredType,
    /// What it was passed, where that may name the caller's own invocant of
    /// the class: the answer may be that one, which may be of a child.
    pub args: Vec<InferredType>,
}

/// The ways a value's parts may have been changed by whoever holds it: the
/// hops to the part, and whether the change replaces it. A set: the holder
/// goes through any of them, any number of times, so neither how often one
/// was met nor in which order is part of the question (Lean: `closed_one`,
/// formalisms Solver/Again.lean). A loop whose every arm hands the container
/// out states a way per arm, mostly the same one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize)]
pub struct Escapes(Vec<Escape>);

type Escape = (Vec<crate::model::file_analysis::WriteKey>, bool);

impl Escapes {
    /// The ways, in the order each was first met.
    pub fn ways(&self) -> &[Escape] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl FromIterator<Escape> for Escapes {
    fn from_iter<I: IntoIterator<Item = Escape>>(ways: I) -> Escapes {
        let mut met = HashSet::default();
        Escapes(ways.into_iter().filter(|w| met.insert(w.clone())).collect())
    }
}

impl<'de> serde::Deserialize<'de> for Escapes {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Escapes, D::Error> {
        Vec::<Escape>::deserialize(d).map(Escapes::from_iter)
    }
}

/// An exit of a chase solved with no index: the question, with what the
/// reader's index answered once it is asked.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AskCall {
    pub question: Question,
    pub args: crate::model::witnesses::reducers::PassedArgs,
    /// How many values the asker passes, where it knows (a spread nothing
    /// measured gives the least, a question no call carried nothing).
    pub arity: crate::model::witnesses::ArgCount,
    pub demand: crate::model::witnesses::reducers::Handed,
    /// Whether the question carries a receiver (the aux's base).
    pub on_receiver: bool,
    pub answer: Option<InferredType>,
    /// What the asking frame answers when the reader's index answers the
    /// question nothing: the file's own value of the key. An answer goes
    /// beside it as a class ladder's goes beside the local one when the file
    /// is read (`registry::held_answer`).
    pub otherwise: Option<InferredType>,
}

impl Question {
    /// What the first of two values leaves out, read off the second
    /// (`ReturnExpr::Filled`).
    pub fn fills() -> Question {
        use crate::model::witnesses::ReturnExpr;
        Question::Stated(Box::new(ReturnExpr::Filled { says: Box::new(ReturnExpr::Arg(0)), body: Box::new(ReturnExpr::Arg(1)) }))
    }
}

impl AskCall {
    /// The type that alone may answer, where it leaves nothing out for the
    /// value it is filled in from ([`Question::fills`]).
    pub fn filled(&self) -> Option<&InferredType> {
        use crate::model::witnesses::ReturnExpr;
        let Question::Stated(re) = &self.question else { return None };
        let ReturnExpr::Filled { says, body } = &**re else { return None };
        matches!((&**says, &**body), (ReturnExpr::Arg(0), ReturnExpr::Arg(1))).then(|| self.args.get(0)).flatten()
    }

    /// The question with every list it is asked with that `measure` tells the
    /// values of giving them in its places, and their count.
    pub fn measured(&self, measure: &dyn Fn(&InferredType) -> Option<Vec<InferredType>>) -> std::borrow::Cow<'_, AskCall> {
        use crate::model::witnesses::ArgCount;
        let Some((args, all)) = self.args.measured(measure) else { return std::borrow::Cow::Borrowed(self) };
        let on = matches!(self.question, Question::Value { on: true }) as usize;
        let arity = match (self.arity, all) {
            (ArgCount::AtLeast(_), true) => ArgCount::Exactly((args.len() - on) as u32),
            (arity, _) => arity,
        };
        std::borrow::Cow::Owned(AskCall { args, arity, ..self.clone() })
    }

    /// `rq` asked as this question was: with its arguments, their count and
    /// its demand, and none of what the asker of the whole answer passes.
    pub fn asked<'q>(&self, rq: crate::model::witnesses::ReducerQuery<'q>) -> crate::model::witnesses::ReducerQuery<'q> {
        rq.same_call(self.args.clone(), self.arity).at(None).handed(self.demand)
    }
}

/// What an exit asks: a call the index dispatches, or an attachment it reads.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Question {
    Call(crate::model::witnesses::Callee),
    Read(crate::model::witnesses::WitnessAttachment),
    /// A call of the value it is asked on (`$cb->(…)`, `$cb` the asker's).
    /// `on`: its first argument is the invocant of the call (`$obj->$cb(…)`).
    Value { on: bool },
    /// A contract the file states (a plugin's), applied to the receiver
    /// and arguments the asker fills in: what the dispatched callee answers
    /// once they are known, read by the reader with no decode of the file.
    Stated(Box<crate::model::witnesses::ReturnExpr>),
    /// Whether each of these calls comes back, or writes what it is handed
    /// (`EdgeReads::nth_wait`): the value is `AskCall::otherwise` where they
    /// do, and the one argument, or no value at all, where one does not.
    /// Only a run whose answer is compared, never read, holds one.
    HoldsIf(super::listed::Calls),
    /// As `HoldsIf`, where one of the calls is enough: a value any of them
    /// writes.
    HoldsIfAny(super::listed::Calls),
    /// `$obj->$m(…)` where `$m` is not known here (`Callee::Held`): the
    /// first argument is what `$m` holds, and the call is of each method
    /// that names once it is known.
    Spelled { writer: Option<Box<str>> },
    /// The object a constructor nobody wrote makes of the class it is asked
    /// on (`ReducerRegistry::constructed`). No class's files say it alone, so
    /// one that states a part holds this, and not the call of `new`, which
    /// would say that the file knows of none.
    Constructed,
}

/// What an operation answers on each receiver it was dispatched on.
pub type Cases = Vec<(Receiver, Option<InferredType>)>;

/// A part read (`$obj->{k}`) off a base the solver holds by name. Its cases
/// are filled as a call's are: one per class the system can reach, each the
/// step read off that class alone.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MemberRead {
    pub step: crate::model::witnesses::ProjectionStep,
    pub cases: Cases,
}

/// An object made of a class the solver holds by name. Its cases are filled
/// as a call's are: one per class the system can reach, each the object of
/// that class alone (`registry::object_made`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BlessedAs {
    pub made: Made,
    pub cases: Cases,
}

/// What a constructor puts in the object it makes, whatever class that is of.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Made {
    /// The class the constructor is written in.
    pub home: String,
    /// The namespace the object's slots live in.
    pub space: crate::model::file_analysis::NamespaceId,
    /// The hash it holds.
    pub inside: InferredType,
    /// The value it was blessed from, where that is not known yet: what it
    /// holds goes into `inside` once it is (`ReducerRegistry::object_made`).
    pub taken: Option<Box<Taken>>,
}

/// A value an object is made of that still waits for the caller's arguments
/// (`bless { @_ }, $class`), with what the constructor's file says of the
/// slots it may bring.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Taken {
    pub held: InferredType,
    /// By slot, each once: one not here holds what it was brought.
    pub said: Vec<(String, SaidOfSlot)>,
    /// Code of the file writes slots it does not name, so each slot may hold
    /// anything beside what it was brought.
    pub open: bool,
}

/// What a constructor's own file says of a slot its object was brought.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SaidOfSlot {
    /// It does not stand: the constructor writes the slot itself, or code
    /// replaces it later.
    Replaced,
    /// It stands, beside what the constructor may write there; `settable`
    /// where whoever holds the object may set it.
    Stands { also: Option<InferredType>, settable: bool },
}

impl Made {
    /// The value it is still to be made of, whose names are waited for like
    /// its class's.
    pub fn waits_for(&self) -> Option<&InferredType> {
        self.taken.as_ref().map(|t| &t.held).filter(|t| may_be_unsolved(t))
    }

    pub fn terms(&self) -> impl Iterator<Item = &InferredType> {
        std::iter::once(&self.inside).chain(self.taken.iter().flat_map(|t| {
            let also = t.said.iter().filter_map(|(_, said)| match said {
                SaidOfSlot::Stands { also, .. } => also.as_ref(),
                SaidOfSlot::Replaced => None,
            });
            std::iter::once(&t.held).chain(also)
        }))
    }

    /// `terms`, to write: the same ones in the same order.
    pub fn terms_mut(&mut self) -> impl Iterator<Item = &mut InferredType> {
        std::iter::once(&mut self.inside).chain(self.taken.iter_mut().flat_map(|t| {
            let also = t.said.iter_mut().filter_map(|(_, said)| match said {
                SaidOfSlot::Stands { also, .. } => also.as_mut(),
                SaidOfSlot::Replaced => None,
            });
            std::iter::once(&mut t.held).chain(also)
        }))
    }
}

/// A call whose receiver the solver holds by name. Its cases are filled
/// when its system is solved: one per class the system can reach, each the
/// call dispatched on that class alone.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SendCall {
    pub site: tree_sitter::Point,
    pub callee: crate::model::witnesses::Callee,
    pub args: crate::model::witnesses::reducers::PassedArgs,
    pub passes: crate::model::witnesses::ArgCount,
    pub demand: crate::model::witnesses::reducers::Handed,
    pub home: SendHome,
    pub cases: Cases,
}

/// Which systems can fill a call's cases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SendHome {
    /// A callee only the bag the call was met in names (a code value, a sub
    /// of the file's own): only a system solved over that bag dispatches it.
    Bag(crate::model::witnesses::BagId),
    /// A callee named the same in every file: any reader's index dispatches
    /// it, so the call can be stored with its file's answer.
    Index,
}

impl SendCall {
    /// Whether it passes a value still being solved.
    pub fn passes_unsolved(&self) -> bool {
        self.args.iter().any(|a| a.names_a_pass())
    }

    /// Are `args` every value the call passes, each in its place?
    pub fn whole(&self) -> bool {
        self.passes == crate::model::witnesses::ArgCount::Exactly(self.args.len() as u32)
    }

    /// The home of a call to `callee` met in `bag`.
    pub fn home_of(callee: &crate::model::witnesses::Callee, bag: &crate::model::witnesses::WitnessBag) -> SendHome {
        match callee.is_portable() {
            true => SendHome::Index,
            false => SendHome::Bag(bag.id()),
        }
    }

    /// Whether a system solved over `bag` can fill this call's cases.
    pub fn fills_in(&self, bag: &crate::model::witnesses::WitnessBag) -> bool {
        match self.home {
            SendHome::Index => true,
            SendHome::Bag(at) => at == bag.id(),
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
    names: HashMap<u32, Vec<u32>>,
    /// Who holds whom: for each name, the aux whose equation names it.
    held_by: HashMap<u32, Holders>,
    by_shape: HashMap<u64, Vec<u32>>,
    /// Those whose equation holds a right side nobody has typed yet.
    lazy: HashSet<u32>,
    /// The names this question gave a value (`have_values`).
    solved: HashSet<u32>,
    /// The calls and member reads given cases (`set_send_cases`).
    filled: Vec<u32>,
    /// The unknowns, frames set aside among them, of every system that closed
    /// over free names alone (`stand`).
    standing: HashSet<u32>,
    /// What stands below this name came with the run (`Scope::with_exits`):
    /// the runs after it read it too, so a system given up here lets go of
    /// its value and not of it.
    given: u32,
}

/// The frames set aside for a later system, each with the names its body
/// holds other than its own and who holds whom, kept in step with every
/// write as `AuxTable` is.
#[derive(Default)]
struct DeferredTable {
    map: HashMap<u32, InferredType>,
    /// The frames whose body only takes more in (`widen_frame`).
    widened: HashSet<u32>,
    /// Those whose body holds a right side nobody has typed yet.
    lazy: HashSet<u32>,
    /// The frame beneath which this one was asked (`waits_for`), and those
    /// asked beneath each.
    waits: HashMap<u32, u32>,
    waited: HashMap<u32, Holders>,
    names: HashMap<u32, Vec<u32>>,
    held_by: HashMap<u32, Holders>,
}

/// What a call can be dispatched on where one equation is read, and the
/// unknowns it is read off further.
#[derive(Default)]
struct Met {
    receivers: Receivers,
    next: Vec<(u32, Reach, Making)>,
}

impl Met {
    fn of<'a>(terms: impl IntoIterator<Item = (&'a InferredType, Reach)>, making: Making, calls: bool) -> Met {
        use crate::solver::value::lower;
        let mut met = Met::default();
        for (t, reach) in terms {
            let Met { receivers, next, .. } = &mut met;
            let mut file = |d: lower::Dispatched<'_, _>| match d {
                // A call runs on the class a string names, and `bless` makes
                // an object of it, whoever reads that object.
                lower::Dispatched::Object(c) if calls || making.object => making.file_invocants(InferredType::ClassName(c.clone()), receivers),
                lower::Dispatched::Atom(t) if calls || making.object => making.file_invocants(t.clone(), receivers),
                // A member is read off the object, never off a string naming its class.
                _ if making.tag => {}
                lower::Dispatched::Atom(t) if t.is_text() => {}
                d => receiver_of(d, receivers),
            };
            lower::held_at(t, &reach.path, &mut |t, left| match t {
                InferredType::Pending { pass } => next.push((*pass, Reach { path: left.into(), whole: reach.whole }, making)),
                t if reach.whole || !left.is_empty() => {
                    lower::dispatched_in(t, &mut file);
                    next.extend(t.passes_named().into_iter().map(|n| (n, Reach::parts(), making)));
                }
                t => lower::dispatched_as(t, &mut file, &mut |n| next.push((n, Reach::itself(), making))),
            });
        }
        met
    }
}

/// The unknowns holding one, read in the order they were named. A look at
/// them is charged by the step (`Look`), and how many steps it
/// takes turns on the order: hash order moves between runs, and would cut a
/// question near its limit in one and not in the next.
type Holders = std::collections::BTreeSet<u32>;

/// File `k` under each name it holds.
fn hold(held_by: &mut HashMap<u32, Holders>, k: u32, names: &[u32]) {
    for n in names {
        held_by.entry(*n).or_default().insert(k);
    }
}

/// Take `k` out from under each name it held.
fn unhold(held_by: &mut HashMap<u32, Holders>, k: u32, names: &[u32]) {
    for n in names {
        if let Some(v) = held_by.get_mut(n) {
            v.remove(&k);
            if v.is_empty() {
                held_by.remove(n);
            }
        }
    }
}

impl DeferredTable {
    fn index(&mut self, k: u32) {
        let Some(b) = self.map.get(&k) else { return };
        if b.holds_lazy() {
            self.lazy.insert(k);
        }
        let ns: Vec<u32> = b.passes_named().into_iter().filter(|n| *n != k).collect();
        note_closed(&ns);
        hold(&mut self.held_by, k, &ns);
        self.names.insert(k, ns);
    }

    /// Take the equation of `k` out of the index; the names it held.
    #[must_use = "a name no longer held is let go"]
    fn unindex(&mut self, k: u32) -> Vec<u32> {
        retest(k);
        self.lazy.remove(&k);
        let ns = self.names.remove(&k).unwrap_or_default();
        unhold(&mut self.held_by, k, &ns);
        ns
    }

    fn insert(&mut self, k: u32, body: InferredType) {
        self.widened.remove(&k);
        self.put(k, body);
    }

    fn put(&mut self, k: u32, body: InferredType) {
        let held = self.unindex(k);
        self.map.insert(k, body);
        self.index(k);
        let_go(held, self.names.get(&k));
    }

    /// Forget every frame but those `kept`, and who holds or waits for whom.
    fn keep(&mut self, kept: impl Fn(&u32) -> bool) {
        self.map.retain(|k, _| kept(k) || { note_written(*k); false });
        self.names.retain(|k, _| kept(k));
        self.widened.retain(|k| kept(k));
        self.lazy.retain(|k| kept(k));
        self.held_by.clear();
        self.waits.clear();
        self.waited.clear();
    }

    fn waits_for(&mut self, k: u32, frame: u32) {
        self.waits.insert(k, frame);
        hold(&mut self.waited, k, &[frame]);
    }

    fn remove(&mut self, k: &u32) -> Option<InferredType> {
        let_go(self.unindex(*k), None);
        if let Some(frame) = self.waits.remove(k) {
            unhold(&mut self.waited, *k, &[frame]);
        }
        self.waited.get(k).into_iter().flatten().for_each(|&w| retest(w));
        self.map.remove(k)
    }

    fn get(&self, k: &u32) -> Option<&InferredType> {
        self.map.get(k)
    }

    fn contains_key(&self, k: &u32) -> bool {
        self.map.contains_key(k)
    }

    fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Change the body of `k` in place, its index after it.
    fn edit(&mut self, k: u32, f: impl FnOnce(&mut InferredType)) {
        if !self.map.contains_key(&k) {
            return;
        }
        let held = self.unindex(k);
        if let Some(b) = self.map.get_mut(&k) {
            f(b);
        }
        self.index(k);
        let_go(held, self.names.get(&k));
    }
}

fn shape_hash(a: &Aux) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    a.base.hash(&mut h);
    a.op.hash(&mut h);
    h.finish()
}

impl AuxTable {
    fn len(&self) -> usize {
        self.map.len()
    }

    fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    fn get(&self, k: &u32) -> Option<&Aux> {
        self.map.get(k)
    }

    /// Take the equation of `k` out of the index; the names it held.
    #[must_use = "a name no longer held is let go"]
    fn unindex(&mut self, k: u32) -> Vec<u32> {
        retest(k);
        if let Some(old) = self.map.get(&k) {
            let h = shape_hash(old);
            if let Some(v) = self.by_shape.get_mut(&h) {
                v.retain(|n| *n != k);
                if v.is_empty() {
                    self.by_shape.remove(&h);
                }
            }
        }
        self.lazy.remove(&k);
        let ns = self.names.remove(&k).unwrap_or_default();
        unhold(&mut self.held_by, k, &ns);
        ns
    }

    fn index(&mut self, k: u32) {
        let Some(a) = self.map.get(&k) else { return };
        if aux_terms(a).iter().any(|t| t.holds_lazy()) {
            self.lazy.insert(k);
        }
        let ns = aux_names(a);
        note_closed(&ns);
        hold(&mut self.held_by, k, &ns);
        self.names.insert(k, ns);
        self.by_shape.entry(shape_hash(a)).or_default().push(k);
    }

    fn insert(&mut self, k: u32, a: Aux) {
        let held = self.unindex(k);
        self.map.insert(k, a);
        self.index(k);
        let_go(held, self.names.get(&k));
    }

    fn remove(&mut self, k: &u32) -> Option<Aux> {
        let_go(self.unindex(*k), None);
        self.map.remove(k)
    }

    /// Change the equation of `k` in place, its index after it.
    fn edit(&mut self, k: u32, f: impl FnOnce(&mut Aux)) {
        if !self.map.contains_key(&k) {
            return;
        }
        let held = self.unindex(k);
        if let Some(a) = self.map.get_mut(&k) {
            f(a);
        }
        self.index(k);
        let_go(held, self.names.get(&k));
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
    static REREAD: std::cell::RefCell<HashSet<u32>> = Default::default();
    /// The unknowns `set_aside_closed` has to look at: each one whose
    /// equation was written, or that was solved, since it last found the
    /// unknown held open. Any other is held open still, or is an aux it does
    /// not take (none in `REREAD`), which only a write can put there.
    static RETEST: std::cell::RefCell<std::collections::BTreeSet<u32>> = Default::default();
    /// Those it found held open by nothing and has not handed over: it hands
    /// over one a call, and looks at that one again first.
    static READY: std::cell::RefCell<std::collections::BTreeSet<u32>> = Default::default();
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
    static FRAMES_OPEN: std::cell::RefCell<FramesOpen> = Default::default();
    static CLOSED: std::cell::RefCell<ClosedNames> = Default::default();
    static WRITTEN: std::cell::RefCell<Written> = Default::default();
    /// The stored rows now being read, outermost first (`RowReading`).
    static READING: std::cell::RefCell<Reading> = Default::default();
}

/// The equation of `k` changes, or goes: what it and its holders wait on may
/// be another name now. GoesBy by the tables' own writes, so no writer has
/// to remember it.
fn retest(k: u32) {
    note_written(k);
    READING.with(|r| {
        let r = &mut *r.borrow_mut();
        // What a row takes up later is walked then.
        if !r.holds_nothing() {
            r.unseen.insert(k);
        }
    });
    RETEST.with(|r| r.borrow_mut().insert(k));
}

/// The equations written while anybody follows them (`Receivers`), in the
/// order they were.
#[derive(Default)]
struct Written {
    names: Vec<u32>,
    followers: usize,
}

/// The equation of `k` is written, or goes. GoesBy by the tables' own writes,
/// so no writer has to remember it.
fn note_written(k: u32) {
    WRITTEN.with(|w| {
        let w = &mut *w.borrow_mut();
        if w.followers > 0 {
            w.names.push(k);
        }
    });
}

/// An equation that held `held` holds `now` instead: what a row being read
/// held through it may be held by no row now. GoesBy where the tables write,
/// so no writer has to remember it.
fn let_go(held: Vec<u32>, now: Option<&Vec<u32>>) {
    READING.with(|r| {
        let Reading { terms, let_go, .. } = &mut *r.borrow_mut();
        if !terms.is_empty() {
            let_go.extend(held.into_iter().filter(|n| !now.is_some_and(|now| now.contains(n))));
        }
    });
}

/// The names a query has closed (`close_live`).
#[derive(Default)]
struct ClosedNames {
    names: HashSet<u32>,
    /// Those an equation written since its close names: a close reads the
    /// name in every equation there is, so only a later write can.
    late: std::collections::BTreeSet<u32>,
}

/// An equation naming `names` is written. GoesBy by the tables' own writes,
/// so no writer has to remember it.
fn note_closed(names: &[u32]) {
    CLOSED.with(|c| {
        let ClosedNames { names: closed, late } = &mut *c.borrow_mut();
        late.extend(names.iter().filter(|n| closed.contains(n)));
    });
}

/// The closed names some equation may name still, each handed over once: the
/// caller closes them again (`close_live`).
pub fn take_late_closed() -> Vec<u32> {
    CLOSED.with(|c| std::mem::take(&mut c.borrow_mut().late).into_iter().collect())
}

/// One query's set-aside equations: its aux unknowns, its deferred frames
/// and the aux a closing name was read into.
#[derive(Default)]
struct Tables {
    aux: AuxTable,
    deferred: DeferredTable,
    reread: HashSet<u32>,
    retest: std::collections::BTreeSet<u32>,
    ready: std::collections::BTreeSet<u32>,
    frames: FramesOpen,
    closed: ClosedNames,
    written: Written,
    reading: Reading,
}

impl Tables {
    fn take() -> Tables {
        Tables {
            aux: AUX.with(|a| std::mem::take(&mut *a.borrow_mut())),
            deferred: DEFERRED.with(|d| std::mem::take(&mut *d.borrow_mut())),
            reread: REREAD.with(|r| std::mem::take(&mut *r.borrow_mut())),
            retest: RETEST.with(|r| std::mem::take(&mut *r.borrow_mut())),
            ready: READY.with(|r| std::mem::take(&mut *r.borrow_mut())),
            frames: FRAMES_OPEN.with(|f| std::mem::take(&mut *f.borrow_mut())),
            closed: CLOSED.with(|c| std::mem::take(&mut *c.borrow_mut())),
            written: WRITTEN.with(|w| std::mem::take(&mut *w.borrow_mut())),
            reading: READING.with(|r| std::mem::take(&mut *r.borrow_mut())),
        }
    }

    fn put(self) {
        AUX.with(|a| *a.borrow_mut() = self.aux);
        DEFERRED.with(|d| *d.borrow_mut() = self.deferred);
        REREAD.with(|r| *r.borrow_mut() = self.reread);
        RETEST.with(|r| *r.borrow_mut() = self.retest);
        READY.with(|r| *r.borrow_mut() = self.ready);
        FRAMES_OPEN.with(|f| *f.borrow_mut() = self.frames);
        CLOSED.with(|c| *c.borrow_mut() = self.closed);
        WRITTEN.with(|w| *w.borrow_mut() = self.written);
        READING.with(|r| *r.borrow_mut() = self.reading);
    }
}

/// Every live unknown the rows reached when last asked, by the one it was
/// reached through. One that loses another holder is held still, and only
/// what was reached through one that is let go is looked at again.
type HeldByRows = HashMap<u32, HeldBy>;

#[derive(Clone, Copy)]
struct HeldBy {
    /// A row's term (`None`), or an unknown reached before this one.
    through: Option<u32>,
    /// How many rows were being read when it was reached: never fewer than
    /// for what it was reached through. So one reached at fewer rows than
    /// this was not reached through this, and may take its holder's place.
    rows: usize,
}

/// The stored rows being read, and what they hold open.
#[derive(Default)]
struct Reading {
    /// The names each row's term holds, as its reader has it now.
    terms: Vec<Vec<u32>>,
    /// How many of `terms` hold each name.
    holding: HashMap<u32, u32>,
    held: HeldByRows,
    /// The names that gained a row, lost a holder, or were written, since
    /// `held` was brought up to date.
    gained: Holders,
    let_go: Holders,
    unseen: Holders,
    /// Those `held` lost that `set_aside_closed` has not looked at yet.
    freed: Holders,
}

impl Reading {
    /// The row at `depth` holds `names` in place of what it held.
    fn hold(&mut self, depth: usize, names: Vec<u32>) {
        self.take_up(&names);
        for n in std::mem::replace(&mut self.terms[depth], names) {
            let left = self.holding.get_mut(&n).expect("a name held is counted");
            *left -= 1;
            if *left == 0 {
                self.holding.remove(&n);
                self.let_go.insert(n);
            }
        }
    }

    /// Whether no row holds an unknown, and none has let one go since
    /// `held` was brought up to date.
    fn holds_nothing(&self) -> bool {
        self.holding.is_empty() && self.held.is_empty() && self.gained.is_empty() && self.let_go.is_empty()
    }

    /// Where it `holds_nothing`: forget what was written and freed before.
    fn begin_over(&mut self) -> bool {
        let nothing = self.holds_nothing();
        if nothing {
            self.unseen.clear();
            self.freed.clear();
        }
        nothing
    }

    fn take_up(&mut self, names: &[u32]) {
        for n in names {
            *self.holding.entry(*n).or_default() += 1;
        }
        self.gained.extend(names);
    }
}

/// `read` a stored row. The names its answer still holds are the row's
/// around it until that one's term is said again, with the answer in it:
/// let go between the two, a chain of rows would drop all it holds and take
/// it up again at each.
pub fn reading_row<E>(read: impl FnOnce(&RowReading) -> Result<Option<InferredType>, E>) -> Result<Option<InferredType>, E> {
    let row = RowReading::enter();
    let answer = read(&row);
    if let (Ok(Some(t)), Some(around)) = (&answer, row.depth.checked_sub(2)) {
        let names = t.passes_named();
        READING.with(|r| {
            let mut r = r.borrow_mut();
            r.take_up(&names);
            r.terms[around].extend(names);
        });
    }
    answer
}

/// A stored row being read: until this drops, every unknown the row's term
/// reaches is its reader's to solve. A close run meanwhile, the reader's own
/// or that of a question it asks, takes them for a system still open: their
/// calls wait for the reader to dispatch them, and solved before that they
/// would be given up as the top.
pub struct RowReading {
    depth: usize,
}

impl RowReading {
    fn enter() -> RowReading {
        READING.with(|r| {
            let terms = &mut r.borrow_mut().terms;
            terms.push(Vec::new());
            RowReading { depth: terms.len() }
        })
    }

    /// The row's term now holds `names`.
    pub fn holds(&self, names: Vec<u32>) {
        READING.with(|r| r.borrow_mut().hold(self.depth - 1, names));
    }
}

impl Drop for RowReading {
    fn drop(&mut self) {
        READING.with(|r| {
            let mut r = r.borrow_mut();
            r.hold(self.depth - 1, Vec::new());
            r.terms.truncate(self.depth - 1);
        });
    }
}

/// Whether a walk from `k` comes to an unknown `met` answers true of; `met`
/// hands on where the walk goes from each. `found` keeps what a walk settled:
/// every unknown on the way to such a one, or every one it visited if it met
/// none.
fn walk_meets(k: u32, found: &mut HashMap<u32, bool>, walked: &mut u64, met: &mut dyn FnMut(u32, &mut Vec<u32>) -> bool) -> bool {
    if let Some(&open) = found.get(&k) {
        return open;
    }
    let mut from: HashMap<u32, u32> = HashMap::from_iter([(k, k)]);
    let mut stack = vec![k];
    let mut next: Vec<u32> = Vec::new();
    while let Some(at) = stack.pop() {
        *walked += 1;
        let mut open = met(at, &mut next);
        for n in next.drain(..) {
            open |= found.get(&n) == Some(&true);
            if !open && !found.contains_key(&n) && !from.contains_key(&n) {
                from.insert(n, at);
                stack.push(n);
            }
        }
        if open {
            let mut on_the_way = at;
            while found.insert(on_the_way, true) != Some(true) && on_the_way != k {
                on_the_way = from[&on_the_way];
            }
            return true;
        }
    }
    found.extend(from.into_keys().map(|n| (n, false)));
    false
}

/// What reaches a frame open above, asked of many unknowns between writes:
/// each is walked once.
#[derive(Default)]
pub struct OpenAbove(HashMap<u32, bool>);

impl OpenAbove {
    /// Whether `k` reaches a frame open above: `holds_frame_open_above` of it.
    pub fn reached_from(&mut self, k: u32) -> bool {
        walk_meets(k, &mut self.0, &mut 0, &mut |at, next| match is_unknown(at) {
            true if is_aux(at) && frame_open(at) => true,
            true => {
                with_names(at, |ns| next.extend_from_slice(ns));
                false
            }
            false => frame_open(at),
        })
    }
}

/// What turns on something the solver does not hold here, asked of many
/// unknowns between writes: a free name, which a row's reader binds, or a
/// frame open above.
#[derive(Default)]
pub struct TurnsOnAnother(HashMap<u32, bool>);

impl TurnsOnAnother {
    pub fn any_in(&mut self, t: &InferredType) -> bool {
        t.passes_named().into_iter().any(|k| {
            walk_meets(k, &mut self.0, &mut 0, &mut |at, next| match is_unknown(at) && !frame_open(at) {
                true => {
                    with_names(at, |ns| next.extend_from_slice(ns));
                    false
                }
                false => true,
            })
        })
    }
}

/// Which unknowns were there before the one asking began and wait for a frame
/// open above it. They are that frame's to step and to solve, and it stays
/// open all the while, so no step taken meanwhile frees one: each is walked
/// for once, however often the asker looks at what is left to it.
pub struct AnothersOwn {
    aux: u32,
    pass: u32,
    waits: HashMap<u32, bool>,
}

impl AnothersOwn {
    /// What stands now: `pass` is the name the next pass is given.
    pub fn so_far(pass: u32) -> AnothersOwn {
        AnothersOwn { aux: next_aux(), pass, waits: HashMap::default() }
    }

    fn holds(&mut self, k: u32) -> bool {
        let there = if is_aux(k) { k < self.aux } else { k < self.pass };
        if !there {
            return false;
        }
        if let Some(waits) = self.waits.get(&k) {
            return *waits;
        }
        let mut walked = OpenAbove(std::mem::take(&mut self.waits));
        let waits = walked.reached_from(k);
        self.waits = walked.0;
        waits
    }

    /// The unknowns `t` reaches, but for these and what only they reach.
    pub fn left_out(&mut self, t: &InferredType) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::new();
        walk_names(t, &mut |n| match is_unknown(n) && !self.holds(n) {
            true => {
                out.push(n);
                Walk::Into
            }
            false => Walk::Past,
        });
        // One that waits for none may come to: a step taken after this walk
        // may write it.
        self.waits.retain(|_, waits| *waits);
        out
    }

    /// [`left_out`](Self::left_out), but for what only a value reaches that
    /// what it is written to, or guarded by, may leave out: such a value is
    /// wanted once that is closed and `keeps` it (a blessed object takes no
    /// writes, whatever its slots are given). What a made object holds is
    /// wanted once its class is known, by which some of it may go
    /// (`AuxOp::Blessed`), and what fills in a stated type, once that is known
    /// to leave something out (`AskCall::filled`). Neither `known` nor what only they reach is looked
    /// at again, and one of them that `closed` has a value for reads as it: a
    /// chain of guards on one value is wanted whole, not each once the one
    /// before it is stepped.
    pub fn wanted<S: std::hash::BuildHasher>(&mut self, t: &InferredType, known: &std::collections::HashSet<u32, S>, closed: Bind, keeps: &dyn Fn(&AuxOp, &InferredType) -> bool) -> Vec<u32> {
        // What the first of a chain of writes is written to: the rest go by it.
        let mut first: HashMap<u32, InferredType> = HashMap::default();
        let as_closed = |base: InferredType| bound(&base, closed).unwrap_or(base);
        let mut written_to = |k: u32| -> InferredType {
            let mut chain = vec![k];
            let base = loop {
                let at = chain[chain.len() - 1];
                if let Some(base) = first.get(&at) {
                    break base.clone();
                }
                let Some(base) = with_aux(at, |a| a.base.clone()) else { break InferredType::Unknown };
                match base {
                    InferredType::Pending { pass } if with_aux(pass, |a| matches!(a.op, AuxOp::Extend { .. })) == Some(true) && !chain.contains(&pass) => chain.push(pass),
                    base => break base,
                }
            };
            first.extend(chain.into_iter().map(|k| (k, base.clone())));
            base
        };
        let mut out: Vec<u32> = Vec::new();
        let mut seen: HashSet<u32> = HashSet::default();
        let mut stack = t.passes_named();
        while let Some(k) = stack.pop() {
            if !is_unknown(k) || known.contains(&k) || self.holds(k) || !seen.insert(k) {
                continue;
            }
            out.push(k);
            enum By { Write, Guard, Class, Filled(InferredType), All }
            let only_base = match with_aux(k, |a| match &a.op {
                AuxOp::Extend { value: Some(_), .. } => By::Write,
                AuxOp::When { .. } => By::Guard,
                AuxOp::Blessed(_) => By::Class,
                AuxOp::Ask(ask) => ask.filled().map_or(By::All, |says| By::Filled(says.clone())),
                _ => By::All,
            }) {
                Some(by @ (By::Write | By::Guard)) => {
                    let base = if matches!(by, By::Write) { written_to(k) } else { with_aux(k, |a| a.base.clone()).unwrap_or(InferredType::Unknown) };
                    let base = as_closed(base);
                    !base.passes_named().is_empty() || with_aux(k, |a| keeps(&a.op, &base)) != Some(true)
                }
                Some(By::Class) => true,
                Some(By::Filled(says)) => {
                    let says = as_closed(says);
                    let open = says.passes_named();
                    if !open.is_empty() || with_aux(k, |a| keeps(&a.op, &says)) != Some(true) {
                        stack.extend(open);
                        continue;
                    }
                    false
                }
                Some(By::All) | None => false,
            };
            match only_base {
                true => stack.extend(with_aux(k, |a| settles_by(a, true)).into_iter().flatten()),
                false => with_names(k, |ns| stack.extend_from_slice(ns)),
            }
        }
        self.waits.retain(|_, waits| *waits);
        out
    }
}

/// What reaches a question, asked of many values between writes: each unknown
/// is walked once.
#[derive(Default)]
pub struct Asking(HashMap<u32, bool>);

impl Asking {
    /// Whether `t` reaches a question: `holds_a_question` of it.
    pub fn reached_from(&mut self, t: &InferredType) -> bool {
        t.passes_named().into_iter().any(|k| {
            walk_meets(k, &mut self.0, &mut 0, &mut |at, next| {
                with_names(at, |ns| next.extend_from_slice(ns));
                with_aux(at, |a| matches!(a.op, AuxOp::Ask(_))) == Some(true)
            })
        })
    }
}

/// One look at what is held open, over tables nothing writes meanwhile.
struct Look {
    held: HeldByRows,
    found: HashMap<u32, bool>,
    walked: u64,
}

impl Look {
    /// A look with what the rows hold up to date, and what they let go since
    /// the last.
    fn begin() -> (Look, Holders) {
        rows_hold_now();
        let (held, freed) = READING.with(|r| {
            let r = &mut *r.borrow_mut();
            (std::mem::take(&mut r.held), std::mem::take(&mut r.freed))
        });
        (Look { held, found: HashMap::default(), walked: 0 }, freed)
    }

    /// Whether the live unknown `k` reaches, through the names it holds and
    /// the frames it was asked beneath (`waits_for`), one still open, a frame
    /// name that is no live unknown, or an unknown the rows being read hold.
    fn held_open(&mut self, k: u32) -> bool {
        let Look { held, found, walked } = self;
        walk_meets(k, found, walked, &mut |at, next| held.contains_key(&at) || waits_on_a_frame(at, next))
    }

    /// The look is over: what the rows hold is kept for the next, and the
    /// walk charged as the walk it is, so the query's budget sees a run of
    /// closes.
    fn end(self) {
        READING.with(|r| r.borrow_mut().held = self.held);
        crate::util::query_budget::charge_work(self.walked);
    }
}

/// Bring what the rows being read hold (`Reading::held`) up to date with what
/// was written since it was last asked. Everyone who asks what a row holds
/// reads that one set: walked afresh for each asker, a row whose calls each
/// close a system would be walked whole for every one of them.
fn rows_hold_now() {
    let (held, gained, let_go, unseen) = READING.with(|r| {
        let r = &mut *r.borrow_mut();
        (std::mem::take(&mut r.held), std::mem::take(&mut r.gained), std::mem::take(&mut r.let_go), std::mem::take(&mut r.unseen))
    });
    let mut now = HeldNow { held, walked: 0 };
    let freed = now.over(&unseen, gained, let_go);
    READING.with(|r| {
        let r = &mut *r.borrow_mut();
        r.held = now.held;
        r.freed.extend(freed);
    });
    crate::util::query_budget::charge_work(now.walked);
}

/// `Reading::held` while it is brought up to date.
struct HeldNow {
    held: HeldByRows,
    walked: u64,
}

impl HeldNow {
    /// What is held no more, now that `written` was, and some names `gained`
    /// a row or were `let_go`.
    fn over(&mut self, written: &Holders, gained: Holders, let_go: Holders) -> Vec<u32> {
        let mut reached: Vec<(u32, Option<u32>)> = gained.into_iter().map(|k| (k, None)).collect();
        for &k in written {
            if !is_live(k) {
                self.held.remove(&k);
            } else if self.held.contains_key(&k) {
                reached_by_rows_through(k, &mut reached);
            } else {
                reached.extend(self.reached_through(k).map(|by| (k, by)));
            }
        }
        self.take_in(reached, &let_go);
        let mut lost: Vec<u32> = let_go.into_iter().filter(|k| !self.stands(*k)).collect();
        let mut dropped: Vec<u32> = Vec::new();
        while let Some(k) = lost.pop() {
            if self.held.remove(&k).is_some() {
                self.walked += 1;
                dropped.push(k);
                with_names(k, |ns| lost.extend(ns.iter().filter(|n| self.held.get(n).is_some_and(|by| by.through == Some(k)))));
            }
        }
        let again = dropped.iter().filter_map(|k| self.reached_through(*k).map(|by| (*k, by))).collect();
        self.take_in(again, &Holders::new());
        dropped.retain(|k| !self.held.contains_key(k));
        dropped
    }

    /// Take in what was `reached`, and what it reaches. One of `let_go` held
    /// by nothing it was reached through before is held by this instead, and
    /// what was reached through it stands.
    fn take_in(&mut self, mut reached: Vec<(u32, Option<u32>)>, let_go: &Holders) {
        let reading = READING.with(|r| r.borrow().terms.len());
        while let Some((k, through)) = reached.pop() {
            let rows = through.map_or(reading, |by| self.held.get(&by).map_or(reading, |by| by.rows));
            match self.held.get(&k).copied() {
                Some(by) => {
                    if let_go.contains(&k) && (through.is_none() || rows < by.rows) && !self.stands(k) {
                        self.held.insert(k, HeldBy { through, ..by });
                    }
                }
                None if is_live(k) => {
                    self.held.insert(k, HeldBy { through, rows });
                    self.walked += 1;
                    reached_by_rows_through(k, &mut reached);
                }
                None => {}
            }
        }
    }

    /// What the rows reach `k` through: a term, or an unknown they hold.
    fn reached_through(&self, k: u32) -> Option<Option<u32>> {
        if held_by_a_term(k) {
            return Some(None);
        }
        let mut above = Vec::new();
        holders_of(k, &mut above);
        above.into_iter().find(|h| self.held.contains_key(h) && !waits_beneath(*h)).map(Some)
    }

    /// Whether what `k` was reached through reaches it still.
    fn stands(&self, k: u32) -> bool {
        match self.held.get(&k).map(|by| by.through) {
            None => true,
            Some(None) => held_by_a_term(k),
            Some(Some(by)) => self.held.contains_key(&by) && with_names(by, |ns| ns.contains(&k)),
        }
    }
}

/// What a row that holds `k` holds through it: nothing where `k` was asked
/// beneath a frame, whose system then holds all of it open. The arguments of
/// a round call hold those of the one before, and each row read for one would
/// take in every round call before it. Nor where a fill leaves `k` for later:
/// its system is open as long as the question that reads the row.
fn reached_by_rows_through(k: u32, reached: &mut Vec<(u32, Option<u32>)>) {
    if !waits_beneath(k) && !is_left(k) {
        with_names(k, |ns| reached.extend(ns.iter().map(|n| (*n, Some(k)))));
    }
}

/// Whether `k` was asked beneath a frame (`waits_for`).
fn waits_beneath(k: u32) -> bool {
    DEFERRED.with(|d| d.borrow().waits.contains_key(&k))
}

/// Whether the term of a row being read names `k`.
pub fn held_by_a_term(k: u32) -> bool {
    READING.with(|r| r.borrow().holding.contains_key(&k))
}

/// Whether the live unknown `at` names, or was asked beneath, a frame no
/// system set aside solves; `next` takes the live unknowns it does.
fn waits_on_a_frame(at: u32, next: &mut Vec<u32>) -> bool {
    let asked_beneath = DEFERRED.with(|d| d.borrow().waits.get(&at).copied());
    next.extend(asked_beneath.filter(|n| is_live(*n)));
    frame_open(at) || asked_beneath.is_some_and(frame_open) || with_names(at, |ns| {
        ns.iter().filter(|n| **n != at).any(|&n| {
            let live = is_live(n);
            if live {
                next.push(n);
            }
            !live && !is_aux(n)
        })
    })
}

/// One query's solver tables, from its start to its end. `depth` is how
/// many queries were open below it: only the innermost query's tables are
/// the current ones.
pub struct Scope {
    depth: usize,
}

/// What one run left for other files to say, and what it says of that, for
/// the next run over the same bag to name alike (`Scope::keep_exits`).
#[derive(Default)]
pub struct Exits {
    aux: AuxTable,
    /// The frames of the systems that stand.
    deferred: DeferredTable,
}

impl Exits {
    /// Whether `name` stands for the same value in every run given these.
    pub fn hold(&self, name: u32) -> bool {
        is_free(name) || self.aux.map.contains_key(&name) || self.deferred.contains_key(&name)
    }
}

/// Where a run's own questions begin, and how many it was given.
#[derive(Clone, Copy)]
pub struct Before {
    next: u32,
    len: usize,
}

/// The name the next aux unknown takes.
fn aux_next() -> u32 {
    AUX_NEXT.with(|n| n.get())
}

impl Scope {
    /// Forget what this scope minted, its aux and the frames it set aside: a
    /// run whose answer was copied out (a stored system) owns no name another
    /// query reads. All but the exits: each question another file answers
    /// (`outside`), and whatever is said of nothing the run minted but
    /// exits, a call on one or a part read of one as much as a write. No
    /// close solves one, so it reads in the next run as in this, and an
    /// answer that names it serves there. No operation is left out by its
    /// kind: a run would walk again all that led up to each one left out,
    /// and one question a line makes that the lines squared.
    /// `before` are those this run was given (`Scope::with_exits`).
    pub fn keep_exits(&self, before: Before) -> Exits {
        assert_eq!(OUTER.with(|o| o.borrow().len()), self.depth, "keep_exits on a scope that is not the innermost");
        let frames = FRAMES_OPEN.with(|f| std::mem::take(&mut *f.borrow_mut()));
        let Tables { mut aux, mut deferred, .. } = Tables::take();
        FRAMES_OPEN.with(|f| *f.borrow_mut() = frames);
        aux.solved.clear();
        // What a call answers on each class is worked out where it is read:
        // its equation is the call, and the next run meets it so.
        // A system that stands is met as it was solved, its cases with it.
        for k in std::mem::take(&mut aux.filled) {
            if aux.standing.contains(&k) {
                continue;
            }
            aux.edit(k, |a| a.op.cases_mut().into_iter().for_each(|cases| cases.clear()));
        }
        let new: Vec<u32> = match before.next <= aux_next() {
            true if ((aux_next() - before.next) as usize) < aux.len() => (before.next..aux_next()).filter(|k| aux.map.contains_key(k)).collect(),
            _ => aux.map.keys().copied().filter(|k| *k >= before.next).collect::<std::collections::BTreeSet<u32>>().into_iter().collect(),
        };
        assert_eq!(aux.len() - new.len(), before.len, "a run let go of a question it was given");
        // In the order they were minted, so what one is asked of is settled
        // before it.
        let stands = |aux: &AuxTable, n: &u32| aux.standing.contains(n);
        for k in new {
            if stands(&aux, &k) {
                continue;
            }
            let open = aux.map.get(&k).is_some_and(|a| !matches!(&a.op, AuxOp::Ask(ask) if ask.answer.as_ref() != Some(&outside())));
            // One that names nothing is no wait, and the next run may solve it.
            let settled = open && aux.names.get(&k).is_some_and(|ns| !ns.is_empty() && ns.iter().all(|n| is_free(*n) || stands(&aux, n) || (*n < k && aux.map.contains_key(n))));
            if !settled {
                aux.remove(&k);
            }
        }
        RETEST.with(|r| r.borrow_mut().clear());
        READY.with(|r| r.borrow_mut().clear());
        READING.with(|r| r.borrow_mut().begin_over());
        // Who holds a name is asked to take a system in with all that waits
        // on it. None of these waits: left in, each run's systems took in
        // what every run before had made of the same question.
        aux.held_by.clear();
        deferred.keep(|k| aux.standing.contains(k));
        Exits { aux, deferred }
    }

    /// This scope, just entered, holds `exits` as if it had minted them.
    pub fn with_exits(&self, exits: Exits) -> Before {
        let before = Before { next: aux_next(), len: exits.aux.len() };
        AUX.with(|a| {
            let mut a = a.borrow_mut();
            assert!(a.is_empty(), "exits come into a scope before it mints");
            *a = exits.aux;
            a.given = before.next;
        });
        DEFERRED.with(|d| *d.borrow_mut() = exits.deferred);
        before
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
        // set-aside equation whose names all lie in a solved system). An
        // aux whose equations name nothing but each other, or a name that has
        // a value by now, waits on nothing: a step no answer took in the end
        // (one that did is read through what was solved, `settle_system`).
        let waits = mine.aux.names.values().flatten().any(|n| mine.aux.get(n).is_none() && !mine.deferred.contains_key(n) && !mine.aux.solved.contains(n));
        for (left, what) in [(!mine.deferred.is_empty(), "deferred"), (waits, "aux")] {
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

/// What is open: the frames a query chases and the calls it dispatches, and
/// what each fill leaves for its own next solve.
#[derive(Default)]
struct FramesOpen {
    frames: HashSet<u32>,
    /// `frames`, outermost first.
    nest: Vec<u32>,
    /// The unknowns a fill leaves for later, by the fill. Open to every other
    /// reader, and a plain unknown to the fill itself.
    left: HashMap<u32, u32>,
    /// The fill reading the tables; 0 while it asks a question, whose frames
    /// are other readers.
    reading: u32,
    fills: u32,
}

impl FramesOpen {
    fn open(&self, name: u32) -> bool {
        self.frames.contains(&name) || self.left.get(&name).is_some_and(|fill| *fill != self.reading)
    }
}

/// One fill of a system's calls (`QueryState::fill_sends`), and what it
/// leaves for later; let go when it ends, however it ends.
pub struct Fill {
    id: u32,
    before: u32,
    held: Vec<u32>,
}

/// While a fill asks a question, its tables are read by others.
pub struct FillAsks {
    fill: u32,
}

/// What waits for a call a fill holds back, open as long as the call: told
/// while questions of the system are asked, one that comes to it need not
/// walk on to the call. Each question would walk the whole open system.
pub struct Waiting {
    names: Vec<u32>,
}

impl Fill {
    pub fn begin() -> Fill {
        FRAMES_OPEN.with(|f| {
            let f = &mut *f.borrow_mut();
            f.fills += 1;
            Fill { id: f.fills, before: std::mem::replace(&mut f.reading, f.fills), held: Vec::new() }
        })
    }

    /// Leave the call `name` for this fill to ask once its arguments have a
    /// value.
    pub fn holds_back(&mut self, name: u32) {
        if FRAMES_OPEN.with(|f| f.borrow_mut().left.insert(name, self.id)).is_none() {
            self.held.push(name);
        }
    }

    /// Hand back the calls held that `keep` says are no longer this fill's.
    pub fn keeps(&mut self, keep: impl Fn(u32) -> bool) {
        self.held.retain(|n| keep(*n) || { let_be(*n); false });
    }

    /// Hold no call back any more.
    pub fn holds_none(&mut self) {
        self.held.drain(..).for_each(let_be);
    }

    /// The calls held back may have new readers: what holds them is looked at
    /// again.
    pub fn read_again(&self) {
        self.held.iter().for_each(|n| retest(*n));
    }

    /// Ask a question, until what this gives is dropped.
    pub fn asks(&self) -> FillAsks {
        FRAMES_OPEN.with(|f| f.borrow_mut().reading = 0);
        FillAsks { fill: self.id }
    }

    /// Tell what of the system `inside`, of the frame `name`, waits for that
    /// frame or for a call held back.
    pub fn tells_waiting(&self, name: u32, inside: &HashSet<u32>) -> Waiting {
        let mut stack: Vec<u32> = self.held.iter().copied().chain([name]).collect();
        let mut seen: HashSet<u32> = stack.iter().copied().collect();
        let mut names = Vec::new();
        let mut above = Vec::new();
        while let Some(n) = stack.pop() {
            above.clear();
            holders_of(n, &mut above);
            for k in above.drain(..).filter(|k| inside.contains(k)) {
                if seen.insert(k) {
                    stack.push(k);
                    names.push(k);
                }
            }
        }
        FRAMES_OPEN.with(|f| {
            let left = &mut f.borrow_mut().left;
            names.retain(|k| !left.contains_key(k));
            left.extend(names.iter().map(|k| (*k, self.id)));
        });
        Waiting { names }
    }
}

impl Drop for FillAsks {
    fn drop(&mut self) {
        FRAMES_OPEN.with(|f| f.borrow_mut().reading = self.fill);
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        FRAMES_OPEN.with(|f| {
            let left = &mut f.borrow_mut().left;
            self.names.iter().for_each(|k| { left.remove(k); });
        });
    }
}

impl Drop for Fill {
    fn drop(&mut self) {
        FRAMES_OPEN.with(|f| f.borrow_mut().reading = self.before);
        self.holds_none();
    }
}

/// The call `name` is held back no more.
fn let_be(name: u32) {
    FRAMES_OPEN.with(|f| f.borrow_mut().left.remove(&name));
    retest(name);
}

/// Whether a fill leaves `k` for later.
fn is_left(k: u32) -> bool {
    FRAMES_OPEN.with(|f| f.borrow().left.contains_key(&k))
}

pub fn frame_opens(name: u32) {
    FRAMES_OPEN.with(|f| {
        let f = &mut *f.borrow_mut();
        if f.frames.insert(name) {
            f.nest.push(name);
        }
    });
}

pub fn frame_closes(name: u32) {
    FRAMES_OPEN.with(|f| {
        let f = &mut *f.borrow_mut();
        if f.frames.remove(&name) {
            if let Some(at) = f.nest.iter().rposition(|n| *n == name) {
                f.nest.remove(at);
            }
        }
    });
    // A call dispatched is an unknown still: what holds it waits for it no more.
    if is_aux(name) {
        retest(name);
    }
    DEFERRED.with(|d| d.borrow().waited.get(&name).into_iter().flatten().for_each(|&w| retest(w)));
}

/// The frame opened last of those still open.
fn innermost_open() -> Option<u32> {
    FRAMES_OPEN.with(|f| f.borrow().nest.last().copied())
}

/// Whether `t` names unknowns, all of them the solver's to answer for.
pub fn holds_unsolved(t: &InferredType) -> bool {
    let names = t.passes_named();
    !names.is_empty() && names.iter().all(|&n| solves(n))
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
    match OUTER.with(|o| o.borrow().iter().any(|t| t.frames.open(name))) {
        true => "outer_query",
        false => "closed",
    }
}

/// Whether `name` is a frame the innermost query is chasing, or a call it is
/// dispatching.
pub fn frame_open(name: u32) -> bool {
    FRAMES_OPEN.with(|f| f.borrow().open(name))
}

/// Set the frame `name`'s equation aside until the system of a frame open
/// above it is solved: `body` holds that frame.
pub fn defer_frame(name: u32, body: InferredType) {
    crate::util::ghost_stats::count("solver.frame.deferred");
    DEFERRED.with(|d| d.borrow_mut().insert(name, body));
}

/// Give the frame `name`, set aside, the wider `body`: it holds all the one
/// before does, however it spells that. A system the one before was brought
/// to is solved on from there (`OpenSolve`).
pub fn widen_frame(name: u32, body: InferredType) {
    DEFERRED.with(|d| {
        let mut d = d.borrow_mut();
        d.put(name, body);
        d.widened.insert(name);
    });
}

/// `name`, set aside, was asked beneath the frame `frame` and may name
/// nothing of it. A frame between the two that reads it solves it; until
/// that one closes, no close of something else does, with calls in it
/// nothing has dispatched yet (`no_longer_held_open`).
pub fn waits_for(name: u32, frame: u32) {
    DEFERRED.with(|d| d.borrow_mut().waits_for(name, frame));
}

/// Close the system of frame `name`, set aside with `body`, where all it
/// waits on is outside the query: free names, and systems that stand already.
/// No frame above can add to it, so its unknowns are its solution as far as
/// one is to be had here, and whatever is asked later names them as it does a
/// free one. False, and nothing closed, where a frame open above is part of
/// it, or where nothing outside holds it open: such a system is closed when
/// its questions are answered (`set_aside_closed`), and kept standing it would
/// be worked out again in every run it was handed to.
pub fn stand(name: u32, body: &InferredType) -> bool {
    // Asked of the body alone first: nearly every frame set aside is set
    // aside for one open above, met a few names in, and its system is as
    // large as all that was set aside before it.
    if holds_frame_open_above(name, body) {
        return false;
    }
    let mut inside = system(name, body);
    inside.push(name);
    let own: HashSet<u32> = inside.iter().copied().collect();
    let mut waits = false;
    let mut only_outside = |n: &u32| {
        let outside = is_free(*n) || is_standing(*n);
        waits |= outside;
        outside || own.contains(n)
    };
    let beneath = DEFERRED.with(|d| inside.iter().any(|k| d.borrow().waits.contains_key(k)));
    if beneath || !inside.iter().all(|k| with_names(*k, |ns| ns.iter().all(&mut only_outside))) || !waits {
        return false;
    }
    crate::util::ghost_stats::count("solver.system_stands");
    AUX.with(|a| a.borrow_mut().standing.extend(inside));
    true
}

/// Whether `name` is an unknown of a system that stands (`stand`).
pub fn is_standing(name: u32) -> bool {
    AUX.with(|a| a.borrow().standing.contains(&name))
}

/// Whether `t` waits on nothing the query has still to close.
pub fn names_no_open_system(t: &InferredType) -> bool {
    t.passes_named().iter().all(|n| is_free(*n) || is_standing(*n))
}

pub fn is_deferred(name: u32) -> bool {
    DEFERRED.with(|d| d.borrow().contains_key(&name))
}

/// An unknown set aside for a later system: an aux or a deferred frame.
pub fn is_unknown(name: u32) -> bool {
    is_aux(name) || is_deferred(name)
}

/// Every term of the equation of `a`: its base, and what its operation
/// writes, is passed, or has filled (a filled case is one of them).
fn aux_terms(a: &Aux) -> Vec<&InferredType> {
    let mut ts = vec![&a.base];
    match &a.op {
        AuxOp::Extend { value: Some(v), .. } | AuxOp::When { value: v, .. } => ts.push(v),
        AuxOp::Send(call) => ts.extend(call.args.iter().chain(call.cases.iter().filter_map(|(_, t)| t.as_ref()))),
        AuxOp::Ask(ask) => ts.extend(ask.args.iter().chain(&ask.answer).chain(&ask.otherwise)),
        AuxOp::Member(read) => ts.extend(read.cases.iter().filter_map(|(_, t)| t.as_ref())),
        AuxOp::Blessed(of) => ts.extend(of.made.terms().chain(of.cases.iter().filter_map(|(_, t)| t.as_ref()))),
        AuxOp::Relay { writes } => ts.extend(writes.iter().filter_map(|(_, v)| v.as_ref())),
        AuxOp::Settled(on) => ts.extend(std::iter::once(&on.object).chain(&on.args)),
        AuxOp::Extend { value: None, .. } | AuxOp::Opened { .. } | AuxOp::Project(_) | AuxOp::Reference { .. } => {}
    }
    ts
}

/// `aux_terms`, to write: the same terms in the same order.
fn aux_terms_mut(a: &mut Aux) -> Vec<&mut InferredType> {
    let mut ts = vec![&mut a.base];
    match &mut a.op {
        AuxOp::Extend { value: Some(v), .. } | AuxOp::When { value: v, .. } => ts.push(v),
        AuxOp::Send(call) => {
            let SendCall { args, cases, .. } = &mut **call;
            ts.extend(args.iter_mut());
            ts.extend(cases.iter_mut().filter_map(|(_, t)| t.as_mut()));
        }
        AuxOp::Ask(ask) => {
            let AskCall { args, answer, otherwise, .. } = &mut **ask;
            ts.extend(args.iter_mut());
            ts.extend(answer.iter_mut());
            ts.extend(otherwise.iter_mut());
        }
        AuxOp::Member(read) => ts.extend(read.cases.iter_mut().filter_map(|(_, t)| t.as_mut())),
        AuxOp::Blessed(of) => {
            let BlessedAs { made, cases } = &mut **of;
            ts.extend(made.terms_mut().chain(cases.iter_mut().filter_map(|(_, t)| t.as_mut())));
        }
        AuxOp::Relay { writes } => ts.extend(writes.iter_mut().filter_map(|(_, v)| v.as_mut())),
        AuxOp::Settled(on) => {
            let SettledOn { object, args, .. } = &mut **on;
            ts.extend(std::iter::once(object).chain(args));
        }
        AuxOp::Extend { value: None, .. } | AuxOp::Opened { .. } | AuxOp::Project(_) | AuxOp::Reference { .. } => {}
    }
    ts
}

/// The names `a` is stepped by once they are known: `by_base`, its base
/// alone. What an object holds waits for its class, by which some of it may
/// go, but the value it is made of is one with it.
pub fn settles_by(a: &Aux, by_base: bool) -> Vec<u32> {
    match &a.op {
        AuxOp::Blessed(of) => std::iter::once(&a.base).chain(of.made.waits_for()).flat_map(InferredType::passes_named).collect(),
        _ if by_base => a.base.passes_named(),
        _ => aux_names(a),
    }
}

pub fn aux_names(a: &Aux) -> Vec<u32> {
    aux_terms(a).into_iter().flat_map(InferredType::passes_named).collect()
}

/// Whether `t`, through the unknowns it reaches, holds a frame open above
/// the frame `name`: its equations are then that frame's system's, not
/// `name`'s. A frame set aside (deferred) whose names all lie at or below
/// `name` is one of `name`'s own.
pub fn holds_frame_open_above(name: u32, t: &InferredType) -> bool {
    reached_until(t, &HashSet::default(), &|n| n != name && frame_open(n)).is_none()
}

/// Which names the system of frame `name` waits for, another's to supply: a
/// frame open above, whose system takes it, or a free name (`free`), which a
/// reader of the stored system binds. One that stands (`stand`) waits for
/// such a reader itself, and so does all that reads it.
pub fn waited_for_by(name: u32) -> impl Fn(u32) -> bool {
    move |n| n != name && (is_free(n) || is_standing(n) || frame_open(n))
}

/// The unknowns `t` reaches without passing through one of `known`, or
/// `None` where that comes to a name that has no equation still to be read
/// here and `stops`.
/// `known` are unknowns that reach none, `t` read beside a system already
/// taken in.
pub fn reached_until(t: &InferredType, known: &HashSet<u32>, stops: &dyn Fn(u32) -> bool) -> Option<Vec<u32>> {
    let mut out: Vec<u32> = Vec::new();
    let mut open = false;
    walk_names(t, &mut |n| {
        let unread = is_unknown(n) && !is_standing(n);
        // An unknown stops it too while it is a call being dispatched.
        open |= (!unread || is_aux(n) && !known.contains(&n)) && stops(n);
        let go = unread && !known.contains(&n);
        if go {
            out.push(n);
        }
        match (open, go) {
            (true, _) => Walk::Stop,
            (false, true) => Walk::Into,
            (false, false) => Walk::Past,
        }
    });
    (!open).then_some(out)
}

enum Walk {
    /// Read the names the unknown's own equation holds too.
    Into,
    /// Read these of them.
    To(Vec<u32>),
    Past,
    Stop,
}

/// Hand `met` each name `t` holds, once, and those held by the equation of
/// each it goes `Into`, read in place.
fn walk_names(t: &InferredType, met: &mut dyn FnMut(u32) -> Walk) {
    walk_names_from(t.passes_named(), met);
}

fn walk_names_from(mut stack: Vec<u32>, met: &mut dyn FnMut(u32) -> Walk) {
    let mut seen: HashSet<u32> = HashSet::default();
    while let Some(n) = stack.pop() {
        if !seen.insert(n) {
            continue;
        }
        match met(n) {
            Walk::Into => with_names(n, |names| stack.extend_from_slice(names)),
            Walk::To(names) => stack.extend(names),
            Walk::Past => {}
            Walk::Stop => return,
        }
    }
}

/// Whether `t` itself may be a value the solver still holds by name, so
/// that what it is as a whole is settled only with that name.
pub fn may_be_unsolved(t: &InferredType) -> bool {
    let mut named = false;
    crate::solver::value::lower::dispatched_as(t, &mut |_| {}, &mut |_| named = true);
    named
}

/// The name the next fresh unknown takes: what is minted from here on is
/// named from it up.
pub fn next_aux() -> u32 {
    AUX_NEXT.get()
}

/// The first values of the list `t`, up to `most`: those that stand there
/// whatever the unknowns it names turn out to be. `my $self = shift` on
/// `($self, @r)` takes `$self` however many values `@r` gives.
fn front(t: &InferredType, most: usize) -> Vec<InferredType> {
    use crate::model::file_analysis::WriteKey;
    use crate::model::witnesses::ProjectionStep;
    let slots = |s: &crate::model::file_analysis::Seq| s.prefix().iter().take(most).map(|h| h.open().into_owned()).collect::<Vec<_>>();
    let mut found = Vec::new();
    let mut at = t.clone();
    while found.len() < most {
        let pass = match &at {
            InferredType::Sequence(s) => {
                found.extend(slots(s));
                break;
            }
            InferredType::Pending { pass } => *pass,
            _ => break,
        };
        let further = with_aux(pass, |a| match (&a.op, &a.base) {
            (AuxOp::Project(ProjectionStep::Entries { gives, .. }), InferredType::Sequence(entries)) => {
                found.extend(slots(entries).into_iter().zip(gives).take_while(|(_, g)| g.is_one()).map(|(t, _)| t));
                None
            }
            (AuxOp::Extend { hops, value: Some(InferredType::Sequence(added)), how: how @ Lands { replaces: false, .. } }, base) if hops[..] == [WriteKey::Prepend] && added.is_exact() && !added.slots().is_empty() => {
                found.extend(slots(added));
                Some(base.clone())
            }
            _ => None,
        });
        match further.flatten() {
            Some(base) => at = base,
            None => break,
        }
    }
    found.truncate(most);
    found
}

/// The list `t` less its first value, where that one stands there whatever
/// the unknowns it names turn out to be ([`front`]).
fn past_first(t: &InferredType) -> Option<InferredType> {
    use crate::model::file_analysis::{InferredType as T, ListForm, Seq, Unordered, WriteKey};
    use crate::model::witnesses::ProjectionStep;
    match t {
        T::Sequence(s) if s.is_exact() || !s.prefix().is_empty() => Some(T::Sequence(s.tail(1, &Unordered))),
        T::Pending { pass } => {
            let a = with_aux(*pass, |a| matches!(a.op, AuxOp::Project(ProjectionStep::Entries { .. }) | AuxOp::Extend { .. }).then(|| a.clone()))??;
            match (a.op, a.base) {
                (AuxOp::Project(ProjectionStep::Entries { form, gives }), T::Sequence(entries)) if gives.first().is_some_and(|g| g.is_one()) => {
                    let rest = entries.slots().iter().zip(gives).skip(1).map(|(h, g)| (h.open().into_owned(), g)).collect();
                    Some(T::listed(rest, form, &Unordered))
                }
                (AuxOp::Extend { hops, value: Some(T::Sequence(added)), how: how @ Lands { replaces: false, .. } }, base) if hops[..] == [WriteKey::Prepend] && added.is_exact() => match added.slots().len() {
                    0 => None,
                    1 => Some(base),
                    _ => {
                        let left: Vec<_> = added.slots().iter().skip(1).cloned().collect();
                        Some(mint_aux(base, AuxOp::Extend { hops, value: Some(T::Sequence(Seq::tuple(left.into(), ListForm::Values))), how }))
                    }
                },
                _ => None,
            }
        }
        _ => None,
    }
}

/// Whether the list `t` stands for its values, so a test counts them.
fn is_list_of_values(t: &InferredType) -> bool {
    use crate::model::file_analysis::ListForm;
    use crate::model::witnesses::ProjectionStep;
    let mut at = t.clone();
    loop {
        let pass = match &at {
            InferredType::Sequence(s) => return s.form == ListForm::Values,
            InferredType::Pending { pass } => *pass,
            _ => return false,
        };
        let below = with_aux(pass, |a| match &a.op {
            AuxOp::Project(ProjectionStep::Entries { form, .. }) => Err(*form == ListForm::Values),
            AuxOp::Extend { hops, .. } if hops[..] == [crate::model::file_analysis::WriteKey::Prepend] => Ok(a.base.clone()),
            _ => Err(false),
        });
        match below {
            Some(Ok(base)) => at = base,
            Some(Err(is)) => return is,
            None => return false,
        }
    }
}

/// Any of `reads`, where no class order is asked for it: two values already
/// known may be of a class and one above it, which only the asker's order
/// joins, so there it is `None`.
fn one_of(reads: &[InferredType]) -> Option<InferredType> {
    let mut known = reads.iter().filter(|t| t.passes_named().is_empty());
    let first = known.next();
    if known.any(|t| Some(t) != first) {
        return None;
    }
    crate::model::file_analysis::join_all(reads, &crate::model::file_analysis::Unordered)
}

/// What `op` reads of the list `base` where the front of it alone says.
pub fn read_off_front(base: &InferredType, op: &AuxOp) -> Option<InferredType> {
    use crate::model::file_analysis::WriteKey;
    use crate::model::witnesses::{Holds, ProjectionStep};
    let arms: &[InferredType] = match base {
        InferredType::Union(arms) => arms,
        one => std::slice::from_ref(one),
    };
    let nth = match op {
        AuxOp::Project(ProjectionStep::ArrayIndex(i)) => usize::try_from(*i).ok(),
        AuxOp::Project(ProjectionStep::Slot(i)) => Some(*i as usize),
        _ => None,
    };
    if let Some(n) = nth {
        let read: Vec<_> = arms.iter().map(|a| front(a, n + 1).into_iter().nth(n)).collect::<Option<_>>()?;
        return one_of(&read);
    }
    match op {
        AuxOp::Extend { hops, value: None, .. } if hops[..] == [WriteKey::Shift] => {
            let left: Vec<_> = arms.iter().map(past_first).collect::<Option<_>>()?;
            one_of(&left)
        }
        AuxOp::When { holds: Holds::Length(lengths), value } => {
            // Of each arm, whether its length passes: `None` is not known.
            let passes = |a: &InferredType| match a {
                InferredType::Sequence(_) => Some(a.may_have_length(*lengths)),
                InferredType::Pending { .. } => {
                    let n = front(a, lengths.told_by()).len() as u32;
                    match (lengths.admits_from(n), lengths.may_admit(n, true)) {
                        (true, _) => Some(true),
                        (_, false) if is_list_of_values(a) => Some(false),
                        _ => None,
                    }
                }
                _ => None,
            };
            let told: Vec<_> = arms.iter().map(passes).collect();
            if told.contains(&Some(true)) {
                return Some(value.clone());
            }
            told.iter().all(|p| *p == Some(false)).then_some(InferredType::Never)
        }
        _ => None,
    }
}

/// What the unknown `k` is, where the front of the list it reads says
/// ([`read_off_front`]), once names in its equation have their values.
pub fn told_by_front(k: u32) -> Option<InferredType> {
    use crate::model::witnesses::{Holds, ProjectionStep};
    let on_a_list = |base: &InferredType| match base {
        InferredType::Pending { pass } => with_aux(*pass, |b| matches!(&b.op, AuxOp::Project(ProjectionStep::Entries { .. }) | AuxOp::Extend { .. })) == Some(true),
        InferredType::Union(_) | InferredType::Sequence(_) => true,
        _ => false,
    };
    let a = with_aux(k, |a| {
        let reads = on_a_list(&a.base) && matches!(&a.op, AuxOp::Project(ProjectionStep::ArrayIndex(_) | ProjectionStep::Slot(_)) | AuxOp::When { holds: Holds::Length(_), .. } | AuxOp::Extend { value: None, .. });
        reads.then(|| a.clone())
    })??;
    read_off_front(&a.base, &a.op).filter(|v| !v.passes_named().contains(&k))
}

/// A fresh aux unknown for `op` on `base`, held by name.
pub fn mint_aux(base: InferredType, op: AuxOp) -> InferredType {
    // One operation on one value is one unknown, however often the chase
    // meets it, and one that adds nothing to its own answer
    // (`once_is_enough`) leaves that answer as it is.
    let same = |a: &Aux| a.base == base && a.op == op;
    if let InferredType::Pending { pass } = &base {
        if is_aux(*pass) && op.once_is_enough() && aux_of(*pass).is_some_and(|a| a.op == op) {
            return base;
        }
    }
    if let Some(read) = read_off_front(&base, &op) {
        return read;
    }
    let h = shape_hash(&Aux { base: base.clone(), op: op.clone() });
    if let Some(name) = AUX.with(|a| a.borrow().find(&same, h)) {
        return InferredType::pending(name);
    }
    let name = AUX_NEXT.with(|n| {
        let v = n.get();
        n.set(if v == u32::MAX { AUX_BASE } else { v + 1 });
        v
    });
    crate::util::ghost_stats::count(match op {
        AuxOp::Extend { .. } => "solver.aux.extend",
        AuxOp::Project(_) => "solver.aux.project",
        AuxOp::Member(_) => "solver.aux.member",
        AuxOp::Send(_) => "solver.aux.send",
        AuxOp::Reference { .. } => "solver.aux.reference",
        AuxOp::Ask(_) => "solver.aux.ask",
        AuxOp::Relay { .. } => "solver.aux.relay",
        AuxOp::Opened { .. } => "solver.aux.opened",
        AuxOp::When { .. } => "solver.aux.when",
        AuxOp::Settled(_) => "solver.aux.settled",
        AuxOp::Blessed(_) => "solver.aux.blessed",
    });
    AUX.with(|a| a.borrow_mut().insert(name, Aux { base, op }));
    InferredType::pending(name)
}

pub fn is_aux(name: u32) -> bool {
    name >= AUX_BASE
}

/// Free names (a stored system's receiver and arguments) live below the
/// aux names and above every frame name a query hands out.
pub const FREE_BASE: u32 = 1 << 29;

/// The free unknown `k` (0 = the receiver, 1 + n = argument n).
pub fn free(k: u32) -> InferredType {
    InferredType::pending(FREE_BASE + k)
}

/// The free unknown an exit is answered by while its file alone is read: what
/// other files say, which nothing here closes.
pub fn outside() -> InferredType {
    InferredType::pending(AUX_BASE - 1)
}

pub fn is_free(name: u32) -> bool {
    (FREE_BASE..AUX_BASE).contains(&name)
}

/// Whether `t` is a value the row's reader fills in: what it was passed, or
/// what another file answers.
pub fn is_left_to_reader(t: &InferredType) -> bool {
    matches!(t, InferredType::Pending { pass } if is_free(*pass) || with_aux(*pass, |a| matches!(a.op, AuxOp::Ask(_))) == Some(true))
}

/// The value to put in for a name, where there is one.
pub type Bind<'a> = &'a dyn Fn(u32) -> Option<InferredType>;

/// Read every free unknown of `t`'s system as the value `bind` gives it:
/// the term and each aux equation it reaches, rewritten in place. What a
/// stored system says once a caller supplies its receiver and arguments,
/// before its calls are filled and it is solved.
pub fn instantiate(t: &InferredType, order: &dyn TypeOrder, bind: Bind) -> InferredType {
    bind_names(t, order, &|n| if is_free(n) { bind(n - FREE_BASE) } else { None })
}

/// Read each name `bind` gives a value for as that value, in `t` and in
/// every equation of its system.
pub fn bind_names(t: &InferredType, order: &dyn TypeOrder, bind: Bind) -> InferredType {
    bind_names_in(t, aux_reached(t), order, bind)
}

/// [`bind_names`] in `t` and in the `equations` alone.
pub fn bind_names_in(t: &InferredType, mut equations: Vec<u32>, order: &dyn TypeOrder, bind: Bind) -> InferredType {
    // Only one naming what is bound is read, and written, again.
    equations.retain(|k| with_names(*k, |ns| ns.iter().any(|n| bind(*n).is_some())));
    let at = |n: &InferredType| bound(n, bind);
    rewrite_equations(equations, order, &at);
    let mut now = t.clone();
    rewrite_in(&mut now, order, &at);
    now
}

/// [`bind_names`] in the equation of the aux `k` alone: the equation as it
/// now stands.
pub fn bind_aux(k: u32, order: &dyn TypeOrder, bind: Bind) -> Option<Aux> {
    rewrite_aux(k, order, &|n| bound(n, bind))
}

fn bound(n: &InferredType, bind: Bind) -> Option<InferredType> {
    match n {
        InferredType::Pending { pass } => bind(*pass),
        _ => None,
    }
}

/// What a rewrite of a system puts in for a node, where it does. A node is
/// asked about as it stands, never once what holds it is rebuilt: an answer
/// may itself hold what is answered for (a caller's own free receiver), and a
/// join of what the arms became can be that answer alone.
type At<'a> = &'a dyn Fn(&InferredType) -> Option<InferredType>;

/// The equations of `names` rewritten by `at`.
fn rewrite_equations(names: Vec<u32>, order: &dyn TypeOrder, at: At) {
    for k in names {
        rewrite_aux(k, order, at);
        if let Some(mut body) = deferred_body(k) {
            if rewrite_in(&mut body, order, at) {
                DEFERRED.with(|d| d.borrow_mut().edit(k, |b| *b = body));
            }
        }
    }
}

/// The equation of the aux `k` rewritten by `at`: as it now stands.
fn rewrite_aux(k: u32, order: &dyn TypeOrder, at: At) -> Option<Aux> {
    let mut moved = false;
    let mut read = |x: &mut _| moved |= rewrite_in(x, order, at);
    // Read outside the tables: a join asks the class order, which reads
    // the index.
    let mut aux = aux_of(k)?;
    read(&mut aux.base);
    match &mut aux.op {
        AuxOp::Extend { value: Some(v), .. } | AuxOp::When { value: v, .. } => read(v),
        AuxOp::Send(call) => {
            call.args.iter_mut().for_each(&mut read);
            call.cases.iter_mut().filter_map(|(_, c)| c.as_mut()).for_each(&mut read);
        }
        AuxOp::Ask(ask) => {
            ask.args.iter_mut().for_each(&mut read);
            ask.answer.iter_mut().for_each(&mut read);
            ask.otherwise.iter_mut().for_each(&mut read);
        }
        AuxOp::Member(m) => m.cases.iter_mut().filter_map(|(_, c)| c.as_mut()).for_each(&mut read),
        AuxOp::Settled(on) => {
            read(&mut on.object);
            on.args.iter_mut().for_each(&mut read);
        }
        AuxOp::Blessed(of) => {
            of.made.terms_mut().for_each(&mut read);
            of.cases.iter_mut().filter_map(|(_, c)| c.as_mut()).for_each(&mut read);
        }
        AuxOp::Relay { writes } => writes.iter_mut().filter_map(|(_, v)| v.as_mut()).for_each(&mut read),
        AuxOp::Extend { value: None, .. } | AuxOp::Opened { .. } | AuxOp::Project(_) | AuxOp::Reference { .. } => {}
    }
    if moved {
        AUX.with(|a| a.borrow_mut().edit(k, |held| *held = aux.clone()));
    }
    Some(aux)
}

/// The value `x` rewritten by `at`; whether that changed it.
fn rewrite_in(x: &mut InferredType, order: &dyn TypeOrder, at: At) -> bool {
    let now = x.rewrite(order, &mut |n| at(n), &mut |_| None);
    now.map(|now| *x = now).is_some()
}

/// The lazy right sides in the set-aside equations the names of `t` reach.
pub fn lazies_reached(t: &InferredType) -> Vec<crate::model::witnesses::RightSides> {
    let mut out: Vec<crate::model::witnesses::RightSides> = Vec::new();
    let holds_one = |k: &u32| AUX.with(|a| a.borrow().lazy.contains(k)) || DEFERRED.with(|d| d.borrow().lazy.contains(k));
    let none = AUX.with(|a| a.borrow().lazy.is_empty()) && DEFERRED.with(|d| d.borrow().lazy.is_empty());
    if none || !t.names_a_pass() {
        return out;
    }
    for k in aux_reached(t).into_iter().filter(holds_one) {
        let mut meet = |x: &InferredType| {
            if x.holds_lazy() {
                x.rewrite(
                    &crate::model::file_analysis::Unordered,
                    &mut |_| None,
                    &mut |n| {
                        if let InferredType::Lazy(l) = n {
                            if !out.contains(l) {
                                out.push(l.clone());
                            }
                        }
                        None
                    },
                );
            }
        };
        AUX.with(|a| a.borrow().get(&k).into_iter().flat_map(aux_terms).for_each(&mut meet));
        DEFERRED.with(|d| d.borrow().get(&k).into_iter().for_each(&mut meet));
    }
    out
}

/// The set-aside equations the names of `t` reach, rewritten by `at`.
pub fn read_reached(t: &InferredType, order: &dyn TypeOrder, at: At) {
    rewrite_equations(aux_reached(t), order, at);
}

/// The right sides a system's solve looked into (`type_lazies`), from its
/// first solve to its last.
#[derive(Default)]
pub struct TypedLazies {
    /// How many right sides more than the ones looked into are typed next.
    more: usize,
    /// What each reads as where it is met.
    read: HashMap<crate::model::witnesses::RightSides, Read>,
}

enum Read {
    /// Met once: the value it typed as.
    As(InferredType),
    /// Met again, so the value it typed as may lead back to it: the unknown
    /// it is.
    Named(InferredType),
}

impl TypedLazies {
    /// What `l`, met anew, reads as. A right side can type as a value that
    /// holds it again (`$h->{k} = [f()]` in `f`, which answers `$h->{k}`), and
    /// read as that value each time it would be written out without end: met
    /// again, it is an unknown whose equation is the value.
    fn met(&mut self, l: &crate::model::witnesses::RightSides, order: &dyn TypeOrder, force: &mut dyn FnMut(&crate::model::witnesses::RightSides) -> InferredType) -> InferredType {
        let v = match self.read.get(l) {
            None => {
                let v = force(l);
                self.read.insert(l.clone(), Read::As(v.clone()));
                return v;
            }
            Some(Read::Named(x)) => return x.clone(),
            Some(Read::As(v)) => v.clone(),
        };
        let itself = InferredType::pending(next_aux());
        let mut v = v;
        rewrite_in(&mut v, order, &|n| matches!(n, InferredType::Lazy(m) if m == l).then(|| itself.clone()));
        let x = mint_aux(v, AuxOp::Relay { writes: Vec::new() });
        self.read.insert(l.clone(), Read::Named(x.clone()));
        x
    }
}

/// The body `t` and the equations of the system of frame `name`, with each
/// right side spelled in `names`, and some others, read as what `force`
/// types it as. `None` where the system holds none of `names`.
///
/// What a right side types as can hold equations with right sides of their
/// own, so a solve that looks into one may next look into those. Each time
/// the solve comes back twice as many are typed: after `r` solves at least
/// `2^r - 1` are typed or none is left, so a system that ever holds `n` of
/// them is solved at most `log2(n + 1) + 1` times. The ones a typed value
/// brought in go first, being the ones the solve was on its way to.
pub fn type_lazies(name: u32, t: &InferredType, names: &[String], typed: &mut TypedLazies, order: &dyn TypeOrder, force: &mut dyn FnMut(&crate::model::witnesses::RightSides) -> InferredType) -> Option<InferredType> {
    let mut seen: std::collections::HashSet<u32> = Default::default();
    let mut t = t.clone();
    let mut left = typed.more;
    typed.more = 2 * typed.more + 1;
    // Right sides met and not typed yet, the last met first.
    let mut waiting: Vec<InferredType> = Vec::new();
    let mut first = true;
    loop {
        let equations: Vec<u32> = system(name, &t).into_iter().chain(aux_reached(&t)).collect();
        // Typing one asks a query, which writes the tables: found first.
        let held: std::cell::RefCell<Vec<InferredType>> = Default::default();
        let find = |n: &InferredType| {
            if matches!(n, InferredType::Lazy(_)) && !held.borrow().contains(n) {
                held.borrow_mut().push(n.clone());
            }
            None
        };
        rewrite_equations(equations.iter().copied().filter(|k| seen.insert(*k)).collect(), order, &find);
        if first {
            t.rewrite(order, &mut |_| None, &mut |n| find(n));
        }
        for n in held.into_inner() {
            if !waiting.contains(&n) {
                waiting.push(n);
            }
        }
        let now: Vec<InferredType> = if first {
            let (asked, rest) = std::mem::take(&mut waiting).into_iter().partition(|n| lazy_named(n, names).is_some());
            waiting = rest;
            asked
        } else {
            let from = waiting.len() - left.min(waiting.len());
            left -= waiting.len() - from;
            waiting.split_off(from)
        };
        if now.is_empty() {
            return (!first).then_some(t);
        }
        first = false;
        let now: Vec<(InferredType, InferredType)> = now
            .into_iter()
            .filter_map(|n| match &n {
                InferredType::Lazy(l) => Some((n.clone(), typed.met(l, order, force))),
                _ => None,
            })
            .collect();
        let read = |n: &InferredType| now.iter().find(|(l, _)| l == n).map(|(_, v)| v.clone());
        rewrite_equations(equations, order, &read);
        rewrite_in(&mut t, order, &read);
        if left == 0 {
            return Some(t);
        }
    }
}

/// The aux equation of `name`, while its system stands.
pub fn aux_of(name: u32) -> Option<Aux> {
    AUX.with(|a| a.borrow().get(&name).cloned())
}

/// The operation the unknowns of the innermost query take over and over on
/// their own answer, in words, where one does. `Err` while the
/// table is being written.
pub fn on_itself() -> Result<Option<String>, std::cell::BorrowError> {
    AUX.with(|a| {
        let a = a.try_borrow()?;
        let mut made: Vec<u32> = a.map.keys().copied().collect();
        made.sort_unstable();
        let what = |k: u32| a.map.get(&k).map(|x| step_of(&x.op));
        let found = crate::util::where_now::most_on_itself(made.into_iter(), what, |k| a.names.get(&k).cloned().unwrap_or_default());
        Ok(found.and_then(|f| f.said(|k| a.map.get(&k).map(|x| said(&x.op)))))
    })
}

/// What makes two unknowns the same operation of the source: everything but
/// the values it is done on.
#[derive(Clone, PartialEq, Eq, Hash)]
enum StepOf<'a> {
    Write(&'a [crate::model::file_analysis::WriteKey]),
    Read(&'a crate::model::witnesses::ProjectionStep),
    Call(&'a crate::model::witnesses::Callee, tree_sitter::Point),
    /// Any other, by its variant.
    Other(std::mem::Discriminant<AuxOp>),
}

fn step_of(op: &AuxOp) -> StepOf<'_> {
    match op {
        AuxOp::Extend { hops, .. } => StepOf::Write(hops),
        AuxOp::Project(step) => StepOf::Read(step),
        AuxOp::Member(m) => StepOf::Read(&m.step),
        AuxOp::Send(c) => StepOf::Call(&c.callee, c.site),
        other => StepOf::Other(std::mem::discriminant(other)),
    }
}

/// `op` in words: what the source spells of it, or the engine's name.
fn said(op: &AuxOp) -> String {
    use crate::model::file_analysis::WriteKey;
    use crate::model::witnesses::ProjectionStep;
    let read = |step: &ProjectionStep| match step {
        ProjectionStep::HashKey(k) => format!("a read of {{{k}}}"),
        ProjectionStep::ArrayIndex(i) => format!("a read of [{i}]"),
        ProjectionStep::ValueHop { member, .. } => format!("a read of the member {member}"),
        other => format!("{other:?}"),
    };
    match op {
        AuxOp::Extend { hops, .. } => {
            let at: String = hops
                .iter()
                .filter_map(|h| match h {
                    WriteKey::Hash(k) | WriteKey::Default(k) => Some(format!("{{{k}}}")),
                    WriteKey::Index(i) => Some(format!("[{i}]")),
                    WriteKey::AnyKey | WriteKey::AnyEntry => Some("{...}".into()),
                    WriteKey::AnyIndex => Some("[...]".into()),
                    _ => None,
                })
                .collect();
            if at.is_empty() { format!("{hops:?}") } else { format!("a write to {at}") }
        }
        AuxOp::Project(step) => read(step),
        AuxOp::Member(m) => read(&m.step),
        AuxOp::Send(c) => format!("the call of {} on line {}", c.callee.name().unwrap_or("a value"), c.site.row + 1),
        AuxOp::Reference { .. } => "Reference".into(),
        AuxOp::Ask(_) => "Ask".into(),
        AuxOp::Relay { .. } => "Relay".into(),
        AuxOp::Opened { .. } => "Opened".into(),
        AuxOp::When { .. } => "When".into(),
        AuxOp::Settled(_) => "Settled".into(),
        AuxOp::Blessed(_) => "Blessed".into(),
    }
}

/// `f` of the aux equation of `name`, read in place.
pub fn with_aux<R>(name: u32, f: impl FnOnce(&Aux) -> R) -> Option<R> {
    AUX.with(|a| a.borrow().get(&name).map(f))
}

/// `t` answering `before` where it is a call the reader's index answers
/// nothing; `None` where `t` waits on no such call, or already says what it
/// answers then.
pub fn or_else(t: &InferredType, before: &InferredType) -> Option<InferredType> {
    let InferredType::Pending { pass } = t else { return None };
    let aux = aux_of(*pass)?;
    let AuxOp::Ask(ask) = aux.op else { return None };
    if ask.otherwise.is_some() || !matches!(ask.question, Question::Call(_)) {
        return None;
    }
    Some(mint_aux(aux.base, AuxOp::Ask(Box::new(AskCall { otherwise: Some(before.clone()), ..*ask }))))
}

/// Whether `t` reaches an unknown ([`aux_reached`]): one it names, since only
/// an unknown is looked into for more.
pub fn reaches_unknown(t: &InferredType) -> bool {
    t.passes_named().into_iter().any(is_unknown)
}

/// The aux unknowns `t` reaches, through each aux's base and value, in the
/// order met.
pub fn aux_reached(t: &InferredType) -> Vec<u32> {
    aux_reached_from(std::iter::once(t))
}

/// `aux_reached` of any of `ts`, in one walk: terms of one system reach most
/// of it each.
pub fn aux_reached_from<'a>(ts: impl IntoIterator<Item = &'a InferredType>) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    walk_names_from(ts.into_iter().flat_map(InferredType::passes_named).collect(), &mut |n| match is_unknown(n) {
        true => {
            out.push(n);
            Walk::Into
        }
        false => Walk::Past,
    });
    out
}

/// The free unknowns `t` turns on (`free`), through every equation it waits
/// for, a question held for another file among them. One no call carries
/// stands in a body that was passed them, and what another file reads is not
/// in that body.
pub fn free_reached(t: &InferredType) -> std::collections::BTreeSet<u32> {
    let mut out = std::collections::BTreeSet::new();
    walk_names(t, &mut |n| match (is_free(n), is_unknown(n)) {
        (true, _) => {
            out.insert(n - FREE_BASE);
            Walk::Past
        }
        (false, true) => match with_aux(n, uncalled_terms).flatten() {
            Some(names) => Walk::To(names),
            None => Walk::Into,
        },
        (false, false) => Walk::Past,
    });
    out
}

/// What a read no call carries is asked of, where `a` holds one: all it names
/// but the arguments of the body it stands in.
fn uncalled_terms(a: &Aux) -> Option<Vec<u32>> {
    match &a.op {
        AuxOp::Ask(ask) if ask.arity == crate::model::witnesses::ArgCount::NoCall && matches!(ask.question, Question::Read(_)) => {
            Some(std::iter::once(&a.base).chain(&ask.answer).chain(&ask.otherwise).flat_map(InferredType::passes_named).collect())
        }
        _ => None,
    }
}

/// Whether `t` reaches a name that is `one`, or an equation with a term that
/// `holds`.
pub fn reaches(t: &InferredType, one: &dyn Fn(u32) -> bool, holds: &dyn Fn(&InferredType) -> bool) -> bool {
    let mut found = false;
    walk_names(t, &mut |n| {
        found = one(n) || with_aux(n, |a| aux_terms(a).into_iter().any(holds)) == Some(true) || DEFERRED.with(|d| d.borrow().get(&n).is_some_and(holds));
        match (found, is_unknown(n)) {
            (true, _) => Walk::Stop,
            (false, true) => Walk::Into,
            (false, false) => Walk::Past,
        }
    });
    found
}

/// `aux_reached`, but for the unknowns of systems that stand.
fn unsettled_reached(t: &InferredType) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    walk_names(t, &mut |n| match is_unknown(n) && !is_standing(n) {
        true => {
            out.push(n);
            Walk::Into
        }
        false => Walk::Past,
    });
    out
}

/// The system closing at frame `name`, whose body chased once is `body`:
/// the frame's equation and every live aux unknown whose names lie inside
/// the system (the frame, other aux of it). Solved by the order-free
/// solver: the frame's least value, and each aux unknown's. `Foreign`
/// when the body or an aux it reaches holds a frame still open above.
/// `names`: what each frame of the system is the value of, where the
/// engine knows (a recursion the solve closes is named by it).
pub fn solve_frame(name: u32, body: &InferredType, order: &dyn TypeOrder, untyped: Untyped, names: &dyn Fn(u32) -> GoesBy) -> Result<(Option<InferredType>, Vec<(u32, Option<InferredType>)>), Unspelled> {
    let mut out = solve_with(Some((name, body)), &system(name, body), order, untyped, names)?;
    let (_, frame) = out.remove(0);
    Ok((frame, out))
}

/// Solve the unknowns `inside` as one system, with the frame `closing` first
/// where they read it.
fn solve_with(closing: Option<(u32, &InferredType)>, inside: &[u32], order: &dyn TypeOrder, untyped: Untyped, names: &dyn Fn(u32) -> GoesBy) -> Result<Vec<(u32, Option<InferredType>)>, Unspelled> {
    let auxes: Vec<(u32, Aux)> = AUX.with(|a| inside.iter().filter_map(|k| a.borrow().get(k).map(|x| (*k, x.clone()))).collect());
    let frames: Vec<(u32, InferredType)> = DEFERRED.with(|d| inside.iter().filter_map(|k| d.borrow().get(k).map(|b| (*k, b.clone()))).collect());
    let mut eqs: Vec<Equation> = closing.iter().map(|(name, body)| Equation { name: *name, term: EqTerm::Body(body) }).collect();
    eqs.extend(frames.iter().map(|(k, b)| Equation { name: *k, term: EqTerm::Body(b) }));
    eqs.extend(auxes.iter().map(|(k, a)| Equation { name: *k, term: EqTerm::Aux(a) }));
    solve_frames_named(&eqs, order, untyped, names)
}

/// The system of a frame whose calls are still being answered. It only gains
/// equations, a call one for each answer it is given, and is solved on from
/// where it was each time, never from nothing: a circle of methods asked for
/// what it passes as often as it has calls costs what it grows by.
///
/// An answer a call was given stays a value it may have when a wider one
/// takes its place (Lean: Solver/Grown.lean). An equation that became another
/// one (a right side typed, a name closed) is no gain: the system starts
/// again (`OpenSolve::read`).
pub struct OpenSolve {
    system: crate::solver::solve::OpenSystem,
    lowered: crate::solver::value::lower::LowerMemo<crate::model::file_analysis::EngineKinds>,
    /// The solver's name for each unknown, and the next one free.
    names: HashMap<u32, u32>,
    next: u32,
    /// Each equation as it was last brought.
    brought: HashMap<u32, Stands>,
    /// What the values brought print as, and hold (`SysKey::printed`).
    printed: (u64, u64),
    runs_list_op: bool,
}

#[derive(PartialEq)]
enum Stands {
    /// The body of a frame, and whether it only takes more in.
    Body(InferredType, bool),
    Aux(Aux),
}

impl Stands {
    /// The equation of the unknown `n` as it stands; `None` where it closed.
    fn of(n: u32) -> Option<Stands> {
        aux_of(n).map(Stands::Aux).or_else(|| DEFERRED.with(|d| {
            let d = d.borrow();
            d.get(&n).map(|b| Stands::Body(b.clone(), d.widened.contains(&n)))
        }))
    }

    fn term(&self) -> EqTerm<'_> {
        match self {
            Stands::Body(t, _) => EqTerm::Body(t),
            Stands::Aux(a) => EqTerm::Aux(a),
        }
    }

    /// What `now` has that this did not, where that is all they differ in;
    /// `None` where `now` is another equation.
    fn gained(&self, now: &Stands) -> Option<Gain> {
        let (was, now) = match (self, now) {
            (Stands::Aux(was), Stands::Aux(now)) => (was, now),
            (Stands::Body(was, _), Stands::Body(now, widened)) => {
                let (before, after) = (body_arms(was), body_arms(now));
                let kept = *widened || before.iter().all(|a| after.contains(a));
                return kept.then(|| Gain::Arms(after.iter().filter(|a| !before.contains(a)).cloned().collect()));
            }
            _ => return None,
        };
        if was == now {
            return Some(Gain::Cases(Cases::new()));
        }
        let (before, after) = (was.op.cases()?, now.op.cases()?);
        let read_alike = match (&was.op, &now.op) {
            (AuxOp::Member(a), AuxOp::Member(b)) => a.step == b.step,
            (a, b) => std::mem::discriminant(a) == std::mem::discriminant(b),
        };
        let kept = before.iter().all(|(on, _)| after.iter().any(|(k, _)| k == on));
        (was.base == now.base && read_alike && kept).then(|| Gain::Cases(after.iter().filter(|case| !before.contains(case)).cloned().collect()))
    }
}

/// What an equation brought before has more.
enum Gain {
    /// Cases a call was answered.
    Cases(Cases),
    /// Arms of a body: a call asked by name is a frame of its own, and a
    /// wider answer stands beside the one before (`Filling::widen`).
    Arms(Vec<InferredType>),
}

impl Gain {
    fn is_empty(&self) -> bool {
        match self {
            Gain::Cases(cases) => cases.is_empty(),
            Gain::Arms(arms) => arms.is_empty(),
        }
    }

    fn values(&self) -> Vec<&InferredType> {
        match self {
            Gain::Cases(cases) => cases.iter().filter_map(|(_, t)| t.as_ref()).collect(),
            Gain::Arms(arms) => arms.iter().collect(),
        }
    }
}

/// Each value the body `t` may be.
fn body_arms(t: &InferredType) -> &[InferredType] {
    match t {
        InferredType::Union(arms) => arms,
        t => std::slice::from_ref(t),
    }
}

/// What came of a read of an open system.
enum ReadOpen {
    Values(Vec<(u32, Option<InferredType>)>),
    /// The system is no longer the one it was brought.
    Another,
}

impl OpenSolve {
    fn new(order: &dyn TypeOrder) -> OpenSolve {
        let cfg = crate::solver::graph::SolveConfig { rules: lang_rules(order), ..crate::solver::graph::SolveConfig::new(&crate::model::file_analysis::SOLVER_RULES) };
        OpenSolve {
            system: crate::solver::solve::OpenSystem::new(crate::solver::graph::Store::with_config(cfg)),
            lowered: Default::default(),
            names: HashMap::default(),
            next: 0,
            brought: HashMap::default(),
            printed: (0, 0),
            runs_list_op: false,
        }
    }

    /// What each unknown `terms` name comes to in the system of the frame
    /// `name`, whose body is `body`: the equations they reach, solved alone,
    /// give what the whole system gives them. `written`: what was written
    /// since `held` was last read. The system is left in `held`, unless it
    /// can't be solved.
    pub fn read(held: &mut Option<OpenSolve>, terms: &[InferredType], written: &[u32], name: u32, body: &InferredType, order: &dyn TypeOrder, untyped: Untyped) -> Result<Vec<(u32, Option<InferredType>)>, Unspelled> {
        loop {
            let fresh = held.is_none();
            crate::util::ghost_stats::count(if fresh { "solver.open.brought" } else { "solver.open.went_on" });
            let mut open = held.take().unwrap_or_else(|| OpenSolve::new(order));
            match open.go_on(terms, written, (name, body), untyped)? {
                ReadOpen::Values(values) => {
                    *held = Some(open);
                    return Ok(values);
                }
                ReadOpen::Another if fresh => unreachable!("a system brought whole is what it was brought"),
                ReadOpen::Another => {}
            }
        }
    }

    fn go_on(&mut self, terms: &[InferredType], written: &[u32], frame: (u32, &InferredType), untyped: Untyped) -> Result<ReadOpen, Unspelled> {
        let stands = |n: u32| match n == frame.0 {
            true => Some(Stands::Body(frame.1.clone(), false)),
            false => Stands::of(n),
        };
        let mut gained: Vec<(u32, Gain)> = Vec::new();
        let mut now: Vec<(u32, Stands)> = Vec::new();
        let written: HashSet<u32> = written.iter().copied().chain([frame.0]).collect();
        for n in written {
            let Some(was) = self.brought.get(&n) else { continue };
            let Some(is) = stands(n) else { return Ok(ReadOpen::Another) };
            match was.gained(&is) {
                Some(more) if more.is_empty() => {}
                Some(more) => {
                    gained.push((n, more));
                    now.push((n, is));
                }
                None => return Ok(ReadOpen::Another),
            }
        }
        gained.sort_unstable_by_key(|(n, _)| *n);
        self.brought.extend(now);
        let mut wanted: Vec<u32> = terms.iter().flat_map(|t| t.passes_named()).collect();
        wanted.sort_unstable();
        wanted.dedup();
        let mut stack = wanted.clone();
        stack.extend(gained.iter().flat_map(|(_, more)| more.values()).flat_map(|t| t.passes_named()));
        let mut new: Vec<u32> = Vec::new();
        while let Some(n) = stack.pop() {
            let ours = n == frame.0 || (is_unknown(n) && !is_standing(n));
            if self.brought.contains_key(&n) || !ours {
                continue;
            }
            let Some(is) = stands(n) else { continue };
            is.term().values().iter().for_each(|t| stack.extend(t.passes_named()));
            self.brought.insert(n, is);
            new.push(n);
        }
        new.sort_unstable();
        crate::util::query_budget::charge_work((new.len() + gained.len()) as u64);
        crate::util::ghost_stats::count_by("solver.system_equations", (new.len() + gained.len()) as u64);
        if !self.bring(&new, &gained)? {
            return Ok(ReadOpen::Another);
        }
        wanted.retain(|n| self.brought.contains_key(n));
        let roots: Vec<N> = wanted.iter().map(|n| self.system.solved(self.names[n])).collect();
        let store = &mut self.system.store;
        let spent = |store: &crate::solver::graph::Store| match store.spent() {
            true => {
                crate::util::ghost_stats::count("solver.spent");
                Err(Unspelled::Spent)
            }
            false => Ok(()),
        };
        spent(store)?;
        let seen = store.lazy_seen();
        if untyped == Untyped::Refused && !seen.is_empty() {
            return Err(Unspelled::Lazy(seen));
        }
        store.print_within(crate::solver::graph::print_room(self.printed.0.min(self.printed.1.max(WRITE_SIZE_BOUND as u64)) as usize, self.runs_list_op));
        let values = self.lowered.read_back(store, &roots, &crate::solver::value::named::Names::brought(), &[]);
        spent(store)?;
        Ok(ReadOpen::Values(wanted.into_iter().zip(values).collect()))
    }

    /// Brings the equations of `new`, and what those before them `gained`. `false`
    /// where the system has to be brought anew.
    fn bring(&mut self, new: &[u32], gained: &[(u32, Gain)]) -> Result<bool, Unspelled> {
        use crate::solver::solve::Brought;
        for n in new {
            self.names.insert(*n, self.next);
            self.next += 1;
        }
        let first = self.next;
        let mut k = Keyer::sharing(&self.names, first);
        let mut values: Vec<&InferredType> = new.iter().flat_map(|n| self.brought[n].term().values()).collect();
        values.extend(gained.iter().flat_map(|(_, more)| more.values()));
        k.count_lists(&values);
        let mut whole: Vec<(u32, Lowered)> = Vec::with_capacity(new.len());
        for n in new {
            let e = match &self.brought[n] {
                Stands::Body(t, _) => Lowered::Grows(body_arms(t).iter().map(|a| k.term(a)).collect::<Result<_, _>>()?),
                Stands::Aux(a) => lowered(&mut k, &Equation { name: *n, term: EqTerm::Aux(a) })?,
            };
            whole.push((self.names[n], e));
        }
        let mut arms: Vec<(u32, KTerm)> = Vec::new();
        for (n, more) in gained {
            let cases = match more {
                Gain::Arms(ts) => {
                    for t in ts {
                        arms.push((self.names[n], k.term(t)?));
                    }
                    continue;
                }
                Gain::Cases(cases) => cases,
            };
            let Stands::Aux(a) = &self.brought[n] else { continue };
            let Some((on, _)) = CasesOn::of(&mut k, a)? else { continue };
            for (receiver, answer) in cases {
                arms.extend(on.arm(&mut k, receiver, answer.as_ref())?.map(|t| (self.names[n], t)));
            }
        }
        let shared = k.shared_eqs();
        self.next += shared.len() as u32;
        let own: Vec<&KTerm> = whole.iter().flat_map(|(_, e)| e.arms()).chain(arms.iter().map(|(_, t)| t)).collect();
        self.printed.0 = self.printed.0.saturating_add(printed(&own, &shared.iter().collect::<Vec<_>>(), first));
        self.printed.1 = self.printed.1.saturating_add(own.iter().copied().chain(&shared).map(|t| t.nodes()).sum());
        self.runs_list_op |= own.iter().copied().chain(&shared).any(|t| t.runs_list_op());
        let mut lower = Lower::with_memo(&mut self.system.store, std::mem::take(&mut self.lowered));
        let mut terms: Vec<(u32, Brought)> = Vec::with_capacity(whole.len() + shared.len());
        for (x, e) in &whole {
            terms.push((*x, match e {
                Lowered::Whole(t) => Brought::Whole(lower.term(t)),
                Lowered::Grows(ts) => Brought::Grows(ts.iter().map(|t| lower.term(t)).collect()),
            }));
        }
        for (i, t) in shared.iter().enumerate() {
            terms.push((first + i as u32, Brought::Whole(lower.term(t))));
        }
        let more = arms.iter().map(|(x, t)| (*x, lower.term(t))).collect();
        let refused = lower.refused;
        self.lowered = lower.into_memo();
        if refused {
            return Err(Unspelled::Refused("a value with no spelling".into()));
        }
        Ok(self.system.bring(terms, more))
    }
}

/// Type nodes the terms `own` are written out, each shared list at every
/// place it stands: the list `x` is `shared[x - first]`.
fn printed(own: &[&KTerm], shared: &[&KTerm], first: u32) -> u64 {
    fn of(shared: &[&KTerm], first: u32, x: u32, known: &std::cell::RefCell<HashMap<u32, u64>>) -> u64 {
        if x < first {
            return 1;
        }
        if let Some(&n) = known.borrow().get(&x) {
            return n;
        }
        // A recursion's own unknowns come round: each is one node there.
        known.borrow_mut().insert(x, 1);
        let n = crate::util::stack::with_stack_headroom(|| shared[(x - first) as usize].printed_by(&|x| of(shared, first, x, known)));
        known.borrow_mut().insert(x, n);
        n
    }
    let known = Default::default();
    own.iter().fold(0u64, |n, t| n.saturating_add(t.printed_by(&|x| of(shared, first, x, &known))))
}

/// The unknowns of the system of the frame `name`; `None` where one reads an
/// unknown whose equation is not of it, so that it can't be solved
/// (`Unspelled::Foreign`). What it reads beside itself is left out on
/// purpose: taken in, the methods that call each other through an object
/// become one system of tens of thousands of unknowns.
pub fn whole_system(name: u32, body: &InferredType) -> Option<HashSet<u32>> {
    let inside: HashSet<u32> = system(name, body).into_iter().collect();
    let lacks = |k: &u32| with_names(*k, |names| names.iter().any(|n| *n != name && is_aux(*n) && !inside.contains(n)));
    (!inside.iter().any(lacks)).then_some(inside)
}

/// The unknowns of `inside`, the system of the open frame `frame`, that read
/// one of `changed`, however far down. What reads the frame reads its body,
/// which no table files while it is open.
pub fn readers_of(changed: &[u32], inside: &HashSet<u32>, frame: (u32, &InferredType)) -> HashSet<u32> {
    let read_by_frame: HashSet<u32> = frame.1.passes_named().into_iter().collect();
    let mut seen: HashSet<u32> = changed.iter().copied().collect();
    let mut stack = changed.to_vec();
    let mut above = Vec::new();
    while let Some(n) = stack.pop() {
        above.clear();
        holders_of(n, &mut above);
        above.extend(read_by_frame.contains(&n).then_some(frame.0));
        stack.extend(above.iter().filter(|k| (inside.contains(k) || **k == frame.0) && seen.insert(**k)));
    }
    seen
}

/// Those of `calls`, of the open frame `frame`, that pass nothing another of
/// them answers, or only what is answered by ones that are passed theirs too.
pub fn waiting_for_none(calls: &HashSet<u32>, inside: &HashSet<u32>, frame: (u32, &InferredType)) -> HashSet<u32> {
    let mut at: HashMap<u32, usize> = calls.iter().enumerate().map(|(i, k)| (*k, i)).collect();
    let mut nodes: Vec<u32> = calls.iter().copied().collect();
    let mut reads: Vec<Vec<usize>> = Vec::new();
    while let Some(&k) = nodes.get(reads.len()) {
        let passed = calls.contains(&k).then(|| with_aux(k, |a| match &a.op {
            AuxOp::Send(call) => call.args.iter().flat_map(|t| t.passes_named()).collect(),
            _ => Vec::new(),
        })).flatten();
        let names = passed.unwrap_or_else(|| match k == frame.0 {
            true => frame.1.passes_named(),
            false => with_names(k, <[u32]>::to_vec),
        });
        reads.push(names.into_iter().filter(|n| inside.contains(n) || *n == frame.0).map(|n| *at.entry(n).or_insert_with(|| {
            nodes.push(n);
            nodes.len() - 1
        })).collect());
    }
    crate::util::query_budget::charge_work(nodes.len() as u64);
    // Each component comes after every one it reaches.
    let mut reaches_a_call = vec![false; nodes.len()];
    let mut first = HashSet::default();
    for part in crate::solver::solve::components(&reads) {
        let waits = part.iter().any(|i| reads[*i].iter().any(|n| reaches_a_call[*n]));
        let asked = part.iter().map(|i| nodes[*i]).filter(|k| calls.contains(k));
        let mut holds = false;
        for k in asked {
            holds = true;
            if !waits {
                first.insert(k);
            }
        }
        part.iter().for_each(|i| reaches_a_call[*i] = waits || holds);
    }
    first
}

/// Whether `a` is a question no index has answered yet.
fn is_unanswered(a: &Aux) -> bool {
    matches!(&a.op, AuxOp::Ask(ask) if ask.answer.is_none())
}

/// What the question `name` is asked with, its receiver first; `None` where
/// `name` is no question.
pub fn asked_with(name: u32) -> Option<Vec<InferredType>> {
    with_aux(name, |a| matches!(a.op, AuxOp::Ask(_)).then(|| aux_terms(a).into_iter().cloned().collect())).flatten()
}

/// Whether `t` reaches a question.
pub fn holds_a_question(t: &InferredType) -> bool {
    let mut met = false;
    walk_names(t, &mut |n| match is_unknown(n) {
        true if with_aux(n, |a| matches!(a.op, AuxOp::Ask(_))) == Some(true) => {
            met = true;
            Walk::Stop
        }
        true => Walk::Into,
        false => Walk::Past,
    });
    met
}

/// The most equations a loop is left to its reader with, who solves them
/// once for each question that comes to them. In a larger one an answer of
/// another file reads as anything (Math::BigFloat's `new` calls most of its
/// file, and most of that calls back through three others).
const MOST_LEFT_OPEN: usize = 64;

/// Whether the system of the frame `name`, whose body is `body`, reads a
/// question no index has answered, and is small enough to leave to a reader
/// with one.
pub fn left_to_its_reader(name: u32, body: &InferredType) -> bool {
    waits_for_its_reader(&system(name, body))
}

/// Whether the system of the unknowns `inside` reads a question no index has
/// answered, and is small enough to leave to a reader with one: solved here,
/// the question would read as anything.
fn waits_for_its_reader(inside: &[u32]) -> bool {
    inside.len() <= MOST_LEFT_OPEN && AUX.with(|a| inside.iter().any(|k| a.borrow().get(k).is_some_and(is_unanswered)))
}

/// What a walk for receivers makes of the values it comes to: the steps
/// that make a value of a value's class (`ref $x`, `bless {}, $x`), met on
/// the way in. One met beside the other changes nothing (the class of an
/// object made in a class is that class), so which were met is all there
/// is to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
struct Making {
    tag: bool,
    object: bool,
}

impl Making {
    fn through(self, op: &AuxOp) -> Making {
        use crate::model::witnesses::ProjectionStep;
        match op {
            AuxOp::Project(ProjectionStep::RefTag { .. }) => Making { tag: true, ..self },
            AuxOp::Project(ProjectionStep::Constructed) => Making { object: true, ..self },
            _ => self,
        }
    }

    /// File what these steps make of the receiver `d` as what a call on it
    /// runs on (`PStep::Invocant`): a string is each class it names, and one
    /// naming none is no case (`Guard::Uncased` reads it).
    fn file_invocants(self, d: InferredType, out: &mut Receivers) {
        let mut file = |t: InferredType| {
            let t = t.into_invocant();
            if !t.is_string() {
                crate::solver::value::lower::dispatched_as(&t, &mut |d| receiver_of(d, out), &mut |_| {});
            }
        };
        match self {
            Making { tag: false, object: false } => file(d),
            Making { tag, object } => {
                if object {
                    d.clone().new_object().into_iter().for_each(&mut file);
                }
                if tag {
                    d.classes_named(&crate::model::file_analysis::Unordered).into_iter().for_each(file);
                }
            }
        }
    }
}

/// The terms the solver reads the value of the aux `a` from (`SysKey`'s
/// lowering of each operation), each with where in it stands what `reach`
/// takes of that value: a write's base, and what it writes where that lands
/// there; a read's base, at the place it reads; a call's cases (`cases`, where
/// given, stands for those of a call still being filled); a question's
/// answer. A call's receiver and arguments, and a question's, are no part
/// of its value: they reach it only through what a case or the answer holds.
fn value_terms<'a>(a: &'a Aux, cases: Option<Vec<&'a InferredType>>, reach: &Reach) -> Vec<(&'a InferredType, Reach)> {
    fn written<'a>(reach: &Reach, hops: &[crate::model::file_analysis::WriteKey], value: &'a Option<InferredType>) -> Option<(&'a InferredType, Reach)> {
        Some((value.as_ref()?, reach.of_written(hops)?))
    }
    let filled = |held: &'a Cases| cases.unwrap_or_else(|| held.iter().filter_map(|(_, t)| t.as_ref()).collect());
    let alike = |ts: Vec<&'a InferredType>| ts.into_iter().map(|t| (t, reach.clone())).collect::<Vec<_>>();
    let read = |step| reach.through(step).into_iter().map(|r| (&a.base, r));
    match &a.op {
        AuxOp::Extend { hops, value, .. } => std::iter::once((&a.base, reach.of_base(hops))).chain(written(reach, hops, value)).collect(),
        AuxOp::Relay { writes } => {
            // A write may move what one before it wrote.
            let reach = writes.iter().fold(reach.clone(), |r, (hops, _)| r.of_base(hops));
            let values: Vec<_> = writes.iter().filter_map(|(hops, v)| written(&reach, hops, v)).collect();
            std::iter::once((&a.base, reach)).chain(values).collect()
        }
        AuxOp::Opened { .. } => alike(vec![&a.base]),
        AuxOp::Project(step) => read(step).collect(),
        // The same container, held by reference.
        AuxOp::Reference { .. } => vec![(&a.base, if reach.is_itself() { Reach::parts() } else { reach.clone() })],
        AuxOp::Send(call) => alike(filled(&call.cases)),
        AuxOp::Member(member) => read(&member.step).chain(alike(filled(&member.cases))).collect(),
        AuxOp::Ask(ask) => alike(ask.answer.iter().collect()),
        AuxOp::When { value, .. } => alike(vec![value]),
        AuxOp::Settled(on) => alike(vec![&a.base, &on.object]),
        AuxOp::Blessed(of) => alike(std::iter::once(&a.base).chain(filled(&of.cases)).collect()),
    }
}

/// Every receiver each call or member read of a system can be dispatched on:
/// each one its receiver's value can be, read off the terms that value is
/// made of through every unknown it reaches (`value_terms`). A class the
/// receiver only holds in a part, or that only another call of the system
/// reaches, is no case of this one: the solver reads a case only where the
/// receiver is that class (`Guard::Isa`). The terms are the lowering's, so
/// the two read the same value.
///
/// Each equation is read once, and again only when it is written: what it
/// then gives more travels to the calls that read it, and to nothing else. A
/// walk per call, taken again after each case, goes over the whole system as
/// often as the system has cases.
#[derive(Default)]
pub struct Dispatched {
    reads: Vec<ReceiverRead>,
    /// Where each read stands in `reads`, and the reads of each unknown.
    at: HashMap<ReadAs, usize>,
    of: HashMap<u32, Vec<usize>>,
    /// How many places below a first step each unknown is read at.
    deep: HashMap<u32, usize>,
    /// Every receiver met, and where it stands: a set of them is their bits.
    receivers: Vec<(Receiver, InferredType)>,
    known: HashMap<Receiver, usize>,
    /// Unknowns written since they were read.
    written: Vec<u32>,
    /// Cases calls being filled were given since, each by its call.
    gained: Vec<(u32, InferredType)>,
    follows: Option<Follows>,
}

/// How much of `WRITTEN` was taken in. It is kept while anybody has one.
struct Follows(usize);

impl Follows {
    fn from_now() -> Self {
        WRITTEN.with(|w| {
            let w = &mut *w.borrow_mut();
            w.followers += 1;
            Follows(w.names.len())
        })
    }
}

/// The equations written since they were last asked for.
pub struct Changes(Follows);

impl Changes {
    pub fn from_now() -> Self {
        Changes(Follows::from_now())
    }

    pub fn take(&mut self) -> Vec<u32> {
        WRITTEN.with(|w| {
            let w = w.borrow();
            let written = w.names[self.0 .0..].to_vec();
            self.0 .0 = w.names.len();
            written
        })
    }
}

impl Drop for Follows {
    fn drop(&mut self) {
        WRITTEN.with(|w| {
            let w = &mut *w.borrow_mut();
            w.followers -= 1;
            if w.followers == 0 {
                w.names.clear();
            }
        });
    }
}

/// How an equation is read: how much of its value, what the steps on the way
/// to it make of that, and for a call or a member read. The receiver of one
/// (`None`) is read off its base alone.
type ReadAs = (u32, Option<(Reach, Making)>, bool);

struct ReceiverRead {
    as_: ReadAs,
    /// What the equation gives itself, and with all it reads.
    own: Bits,
    all: Bits,
    next: Vec<usize>,
    /// The reads that take what this one gives.
    into: std::collections::BTreeSet<usize>,
    /// What was answered of `all` before.
    told: Bits,
}

#[derive(Default, Clone, PartialEq, Eq)]
struct Bits(Vec<u64>);

impl Bits {
    fn insert(&mut self, i: usize) {
        if self.0.len() <= i / 64 {
            self.0.resize(i / 64 + 1, 0);
        }
        self.0[i / 64] |= 1 << (i % 64);
    }

    /// Take `other` in; whether this held less.
    fn take(&mut self, other: &Bits) -> bool {
        if self.0.len() < other.0.len() {
            self.0.resize(other.0.len(), 0);
        }
        self.0.iter_mut().zip(&other.0).fold(false, |grew, (a, b)| {
            let was = std::mem::replace(a, *a | b);
            grew || was != *a
        })
    }

    fn holds(&self, other: &Bits) -> bool {
        other.0.iter().enumerate().all(|(i, b)| b & !self.0.get(i).copied().unwrap_or(0) == 0)
    }

    fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(i, w)| (0..64).filter(move |b| w >> b & 1 == 1).map(move |b| i * 64 + b))
    }
}

/// The equations a read is off, where the tables don't hold them: the frame
/// whose system is being filled, with its body (it is no set-aside unknown),
/// and the cases of the calls still being filled.
pub struct InHand<'f> {
    pub frame: Option<(u32, &'f InferredType)>,
    pub filling: &'f dyn Fn(u32) -> Option<Vec<&'f InferredType>>,
}

impl Dispatched {
    /// Of equations still being written: what the tables write is read
    /// again by itself, what is in hand once `written` says so.
    pub fn following() -> Self {
        Dispatched { follows: Some(Follows::from_now()), ..Default::default() }
    }

    /// The equation of `k`, held in hand, is another now.
    pub fn written(&mut self, k: u32) {
        self.written.push(k);
    }

    /// `case` is one more case of the call `k`, being filled.
    pub fn gains(&mut self, k: u32, case: InferredType) {
        self.gained.push((k, case));
    }

    /// The receivers of the call or member read `send`, how many they are,
    /// and those not answered before.
    pub fn of(&mut self, send: u32, in_hand: &InHand) -> (usize, Receivers) {
        self.catch_up(in_hand);
        let calls = with_aux(send, |a| matches!(a.op, AuxOp::Send(_))).unwrap_or(false);
        let mut new = Vec::new();
        let i = self.read((send, None, calls), &mut new);
        self.new_reads(new, in_hand, Vec::new());
        let r = &mut self.reads[i];
        if r.told.holds(&r.all) {
            return (r.all.iter().count(), Receivers::new());
        }
        let news = r.all.iter().filter(|b| r.told.0.get(b / 64).is_none_or(|w| w >> (b % 64) & 1 == 0));
        let mut out: Receivers = news.map(|b| self.receivers[b].clone()).collect();
        // A case for a class the code states is the case for the same class
        // supposed too (`graph::Core::guard_may_hold`).
        let twice = |on: &Receiver| on.is_supposed() && r.all.iter().any(|b| self.receivers[b].0 != *on && self.receivers[b].0.answers(on));
        out.retain(|on, _| !twice(on));
        r.told = r.all.clone();
        with_aux(send, |a| {
            if calls && a.base.passes_named().is_empty() {
                hand_whole(&a.base, &mut out);
            }
        });
        (r.all.iter().count(), out)
    }

    /// Read again what was written since the last look.
    fn catch_up(&mut self, in_hand: &InHand) {
        let mut written = std::mem::take(&mut self.written);
        if let Some(seen) = &mut self.follows {
            WRITTEN.with(|w| {
                let w = w.borrow();
                written.extend(&w.names[seen.0..]);
                seen.0 = w.names.len();
            });
        }
        written.sort_unstable();
        written.dedup();
        let (mut new, mut grown, mut less) = (Vec::new(), Vec::new(), Vec::new());
        for i in written.iter().filter_map(|k| self.of.get(k)).flatten().copied().collect::<Vec<_>>() {
            let (own, next) = (std::mem::take(&mut self.reads[i].own), std::mem::take(&mut self.reads[i].next));
            let met = self.read_off(self.reads[i].as_.clone(), in_hand);
            self.link(i, met, &mut new);
            let r = &self.reads[i];
            let kept: HashSet<usize> = r.next.iter().copied().collect();
            let gone: Vec<usize> = next.into_iter().filter(|n| !kept.contains(n)).collect();
            match gone.is_empty() && r.own.holds(&own) {
                true => grown.push(i),
                false => less.push(i),
            }
            for n in gone {
                self.reads[n].into.remove(&i);
            }
        }
        for (k, case) in std::mem::take(&mut self.gained) {
            for i in self.of.get(&k).cloned().unwrap_or_default() {
                let (_, Some((reach, making)), calls) = self.reads[i].as_.clone() else { continue };
                self.link(i, Met::of([(&case, reach)], making, calls), &mut new);
                grown.push(i);
            }
        }
        self.new_reads(new, in_hand, grown);
        self.drop_lost(less);
    }

    /// The reads `less` give less than they did: take what is lost from each,
    /// and from those that read it, as far as nothing else they read gives it.
    /// Two that read each other keep what they give one another. A receiver
    /// kept so is a case asked for and never read (`Guard::Isa`), where
    /// working out afresh all that reads `less` walks a circle of methods
    /// whole each time one of its bodies closes a call.
    fn drop_lost(&mut self, mut less: Vec<usize>) {
        let mut steps = 0;
        while let Some(i) = less.pop() {
            let mut all = self.reads[i].own.clone();
            self.reads[i].next.iter().filter(|n| **n != i).for_each(|n| { all.take(&self.reads[*n].all); });
            steps += 1 + self.reads[i].next.len() as u64;
            if !all.holds(&self.reads[i].all) {
                less.extend(self.reads[i].into.iter().copied().filter(|&n| n != i));
                self.reads[i].all = all;
            }
        }
        crate::util::query_budget::charge_work(steps);
    }

    /// Give the read `i` what `met` says beside what it has.
    fn link(&mut self, i: usize, met: Met, new: &mut Vec<usize>) {
        for (key, t) in met.receivers {
            let at = *self.known.entry(key.clone()).or_insert(self.receivers.len());
            if at == self.receivers.len() {
                self.receivers.push((key, t));
            }
            self.reads[i].own.insert(at);
        }
        let mut seen: HashSet<usize> = self.reads[i].next.iter().copied().collect();
        for (n, reach, making) in met.next {
            let n = self.read((n, Some((reach, making)), self.reads[i].as_.2), new);
            if seen.insert(n) {
                self.reads[i].next.push(n);
                self.reads[n].into.insert(i);
            }
        }
    }

    /// Where the read `as_` stands, filed in `new` where it is not made yet.
    fn read(&mut self, mut as_: ReadAs, new: &mut Vec<usize>) -> usize {
        if let Some((reach, _)) = as_.1.as_ref().filter(|(reach, _)| reach.is_deep()) {
            if !self.at.contains_key(&as_) {
                let deep = self.deep.entry(as_.0).or_default();
                *deep += 1;
                if *deep > super::reach::MOST_DEEP {
                    let reach = reach.from_its_first_step();
                    as_.1.as_mut().expect("just matched").0 = reach;
                }
            }
        }
        *self.at.entry(as_.clone()).or_insert_with(|| {
            let k = as_.0;
            self.reads.push(ReceiverRead { as_, own: Bits::default(), all: Bits::default(), next: Vec::new(), into: Default::default(), told: Bits::default() });
            let i = self.reads.len() - 1;
            self.of.entry(k).or_default().push(i);
            new.push(i);
            i
        })
    }

    /// Make the reads `new` and all they come to, then hand what they and
    /// the reads `grown` give to those that take it.
    fn new_reads(&mut self, mut new: Vec<usize>, in_hand: &InHand, mut grown: Vec<usize>) {
        while let Some(i) = new.pop() {
            let met = self.read_off(self.reads[i].as_.clone(), in_hand);
            self.link(i, met, &mut new);
            grown.push(i);
        }
        for &i in &grown {
            let mut all = std::mem::take(&mut self.reads[i].all);
            all.take(&self.reads[i].own);
            self.reads[i].next.iter().for_each(|n| { all.take(&self.reads[*n].all); });
            self.reads[i].all = all;
        }
        let mut steps = grown.len() as u64;
        while let Some(i) = grown.pop() {
            let into = std::mem::take(&mut self.reads[i].into);
            let all = std::mem::take(&mut self.reads[i].all);
            steps += into.len() as u64;
            // One that reads itself holds all it gives.
            grown.extend(into.iter().copied().filter(|&n| n != i && self.reads[n].all.take(&all)));
            self.reads[i].into = into;
            self.reads[i].all = all;
        }
        crate::util::query_budget::charge_work(steps);
    }

    /// What the equation `as_` reads says as it stands.
    fn read_off(&self, (k, taken, calls): ReadAs, in_hand: &InHand) -> Met {
        AUX.with(|a| {
            DEFERRED.with(|d| {
                let (auxes, frames) = (a.borrow(), d.borrow());
                let (a, Some((reach, making))) = (auxes.get(&k), taken) else {
                    return auxes.get(&k).map_or_else(Met::default, |a| Met::of([(&a.base, Reach::itself())], Making::default(), calls));
                };
                if let Some(a) = a {
                    return Met::of(value_terms(a, (in_hand.filling)(k), &reach), making.through(&a.op), calls);
                }
                let body = frames.get(&k).or_else(|| in_hand.frame.filter(|(f, _)| *f == k).map(|(_, body)| body));
                body.map_or_else(Met::default, |b| Met::of([(b, reach)], making, calls))
            })
        })
    }
}

/// Give each object `base` is, whole, to its case: the method reads what the
/// object holds (`docs/adr/object-insides.md`). Only of a receiver that waits
/// for nothing. One still being solved would hold more each time it is read,
/// and its case is asked once, so there the class answers for its slots.
fn hand_whole(base: &InferredType, out: &mut Receivers) {
    for arm in base.receiver_arms().iter().filter(|a| matches!(a, InferredType::Object { .. })) {
        let mut case = Receivers::new();
        crate::solver::value::lower::dispatched_as(arm, &mut |d| receiver_of(d, &mut case), &mut |_| {});
        for key in case.keys() {
            if let Some(held) = out.get_mut(key) {
                *held = arm.clone();
            }
        }
    }
}

/// Each value a call can be dispatched on, by its case key.
pub type Receivers = std::collections::BTreeMap<Receiver, InferredType>;

/// A call's case key: what the solver tells the receiver apart by. Keys
/// order by their text alone, whichever kind they are, so a system's cases
/// (and so its memo key) stand in one order however its receivers are read.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Receiver {
    /// A class's object, exactly of it or of any class below: two cases, as
    /// the methods they may run differ.
    Class(crate::model::file_analysis::ObjectOf),
    /// Any other value that names a class to dispatch on (an invocant, a
    /// parametric type, a branded value), held whole: the solver's opaque
    /// atom, by its spelling.
    Whole(String),
}

impl Receiver {
    /// Whether the case for this receiver is read for `other` too: the same
    /// one, or the same class where this one states it
    /// (`graph::Core::guard_may_hold`).
    fn answers(&self, other: &Receiver) -> bool {
        self == other || matches!((self, other), (Receiver::Class(a), Receiver::Class(b)) if a.states(b))
    }

    fn is_supposed(&self) -> bool {
        matches!(self, Receiver::Class(c) if c.supposed)
    }

    /// The guard under which the solver reads this receiver's case.
    fn guard(&self) -> crate::solver::graph::Guard {
        use crate::solver::graph::Guard;
        match self {
            Receiver::Whole(atom) => Guard::Atom(atom.clone()),
            Receiver::Class(class) => Guard::Is(class.clone()),
        }
    }

    fn text(&self) -> &str {
        match self {
            Receiver::Class(t) => &t.class,
            Receiver::Whole(t) => t,
        }
    }
}

impl Ord for Receiver {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // A class name and a spelling never coincide (a spelling is a JSON
        // object), so the text and a class's marks are a total order.
        let kind = |r: &Receiver| match r {
            Receiver::Class(c) => c.exact as u8 + 2 * c.supposed as u8,
            Receiver::Whole(_) => 4,
        };
        self.text().cmp(other.text()).then_with(|| kind(self).cmp(&kind(other)))
    }
}

impl PartialOrd for Receiver {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// File `d` as the receiver it is, keyed as the solver's send guards tell
/// receivers apart: a class by its name, any other atom whole, so a case
/// filled for it is the case the solver reads.
fn receiver_of(d: crate::solver::value::lower::Dispatched<'_, crate::model::file_analysis::EngineKinds>, out: &mut Receivers) {
    use crate::solver::value::lower::Dispatched;
    match d {
        Dispatched::Object(c) => {
            out.entry(Receiver::Class(c.clone())).or_insert_with(|| InferredType::ClassName(c.clone()));
        }
        Dispatched::Atom(n) => {
            if let Some(atom) = crate::model::file_analysis::opaque_text(n) {
                out.entry(Receiver::Whole(atom)).or_insert_with(|| n.clone());
            }
        }
    }
}

/// Fill the cases of the call or member read `name`.
pub fn set_send_cases(name: u32, cases: Cases) {
    AUX.with(|a| {
        let mut a = a.borrow_mut();
        a.filled.push(name);
        a.edit(name, |aux| {
            if let Some(held) = aux.op.cases_mut() {
                *held = cases;
            }
        })
    });
}

/// Read each closed name of `passes` as its value in every equation still
/// set aside (a deferred frame's body, an aux's terms): a name closes once,
/// and an equation that outlives it would name a pass no system solves.
/// `close` reads the closed names in the terms of all of them at once, since
/// what the names close to is worked out anew each time it is asked.
pub fn close_live(passes: &[(u32, Option<InferredType>)], close: &dyn Fn(&[&InferredType]) -> Vec<InferredType>) {
    let closed: HashSet<u32> = passes.iter().map(|(n, _)| *n).collect();
    let names = |t: &InferredType| t.passes_named().iter().any(|p| closed.contains(p));
    CLOSED.with(|c| c.borrow_mut().names.extend(&closed));
    // The equations to read, found by who holds the closed names. A body
    // naming its own frame is filed under no holder: it is asked by name.
    let mut holders: Vec<u32> = passes.iter().map(|(n, _)| *n).collect();
    passes.iter().for_each(|(n, _)| holders_of(*n, &mut holders));
    holders.sort_unstable();
    holders.dedup();
    crate::util::query_budget::charge_work(holders.len() as u64);
    let mut frames: Vec<u32> = Vec::new();
    // each aux read, with which of its terms hold a closed name
    let mut auxes: Vec<(u32, Vec<usize>)> = Vec::new();
    let now = DEFERRED.with(|d| AUX.with(|a| {
        let (d, a) = (d.borrow(), a.borrow());
        let mut terms = Vec::new();
        for k in &holders {
            if let Some(body) = d.get(k).filter(|b| names(b)) {
                frames.push(*k);
                terms.push(body);
            }
        }
        for k in &holders {
            let Some(aux) = a.get(k) else { continue };
            let held = aux_terms(aux);
            let at: Vec<usize> = (0..held.len()).filter(|&i| names(held[i])).collect();
            if !at.is_empty() {
                terms.extend(at.iter().map(|&i| held[i]));
                auxes.push((*k, at));
            }
        }
        match terms.is_empty() {
            true => Vec::new(),
            false => close(&terms),
        }
    }));
    let mut now = now.into_iter();
    DEFERRED.with(|d| frames.into_iter().zip(&mut now).for_each(|(k, t)| d.borrow_mut().edit(k, |body| *body = t)));
    AUX.with(|a| {
        for (k, at) in auxes {
            a.borrow_mut().edit(k, |aux| {
                let mut terms = aux_terms_mut(aux);
                at.into_iter().zip(&mut now).for_each(|(i, t)| *terms[i] = t);
            });
            REREAD.with(|r| r.borrow_mut().insert(k));
        }
    });
    // Read wherever they stood, by the edits above.
    CLOSED.with(|c| passes.iter().for_each(|(n, _)| {
        c.borrow_mut().late.remove(n);
    }));
}

/// The first unknown set aside (a deferred frame or an aux) whose system
/// now holds nothing outside it and waits for no reader
/// (`waits_for_its_reader`): every name its equations held beyond the
/// system has closed (a closed name that reads as the top takes the names
/// beside it with it), so no system still to be solved will take it. An
/// unknown's value never waits on what holds it (an equation naming it
/// reads it once it closes), so it is solved where it is found, with the
/// system it holds. The unknown, a deferred frame's body, and the system's
/// unknowns (an aux's own name among them).
///
/// Only the unknowns written, solved or let go by a row (`Reading::let_go`)
/// since the last call are looked at (`RETEST`), and what holds each: an
/// unknown is held open by the names it reaches, so one nothing written is
/// reached from is held open still.
pub fn set_aside_closed() -> Option<(u32, Option<InferredType>, Vec<u32>)> {
    let written: Vec<u32> = RETEST.with(|r| std::mem::take(&mut *r.borrow_mut())).into_iter().collect();
    // Asked as every frame closes, and most queries set nothing aside. What
    // is set aside later is written then, and what a later row holds is
    // walked then, so what was written before is let go here: the next look
    // would charge it to a question that didn't write it.
    let none_aside = DEFERRED.with(|d| d.borrow().is_empty()) && REREAD.with(|r| r.borrow().is_empty());
    if none_aside && READING.with(|r| r.borrow_mut().begin_over()) {
        return None;
    }
    let (mut look, free) = Look::begin();
    let ready = no_longer_held_open(&mut look, written.into_iter().chain(free).collect());
    // Frames set aside, and the aux a closing name was read into: an aux
    // still being built (no name of it closed yet) is its frame's to solve.
    // Its close writes it, which puts it up for a look again.
    let taken = |k: &u32| is_deferred(*k) || REREAD.with(|r| r.borrow().contains(k));
    READY.with(|r| r.borrow_mut().extend(ready.into_iter().filter(taken)));
    let mut closed = None;
    let mut unfilled = Unfilled::default();
    while let Some(k) = READY.with(|r| r.borrow().first().copied()) {
        // A write since `k` was found ready may hold it open again.
        if is_live(k) && taken(&k) && !look.held_open(k) {
            // A call in it with a receiver it has no case for is dispatched
            // by a frame that reads it. While one is open that may, giving
            // the system up here would lose the call's answer.
            let undispatched = innermost_open().filter(|_| unfilled.reached_from(k, &mut look.walked));
            if let Some(frame) = undispatched {
                waits_for(k, frame);
            } else {
                let inside = reached_from(k);
                if !waits_for_its_reader(&inside) {
                    closed = Some((k, deferred_body(k), inside));
                    break;
                }
            }
        }
        READY.with(|r| r.borrow_mut().remove(&k));
    }
    look.end();
    closed
}

/// The unknowns the set-aside `k` reaches: a frame's without itself, whose
/// body is its own equation, an aux's with it.
fn reached_from(k: u32) -> Vec<u32> {
    let mut inside = aux_reached(&InferredType::pending(k));
    if is_deferred(k) {
        inside.retain(|n| *n != k);
    }
    inside.sort_unstable();
    inside
}

/// Those of `up`, the live unknowns up for a look, and of those holding them
/// that reach, through the names they hold, only live unknowns: none is a
/// frame still open above, whose system would take them, and none is one a
/// row being read holds (`RowReading`). A holder of one still held open is
/// held open by it, so the walk to the holders stops there.
fn no_longer_held_open(look: &mut Look, mut up: Vec<u32>) -> std::collections::BTreeSet<u32> {
    let mut seen: HashSet<u32> = HashSet::default();
    let mut ready = std::collections::BTreeSet::new();
    while let Some(k) = up.pop() {
        if !seen.insert(k) {
            continue;
        }
        look.walked += 1;
        if is_live(k) {
            if look.held_open(k) {
                continue;
            }
            ready.insert(k);
        } else if !is_aux(k) {
            // An aux solved is read where it stands: what holds it may be
            // free of it now. A frame name that is no live unknown holds it
            // open.
            continue;
        }
        holders_of(k, &mut up);
        DEFERRED.with(|d| up.extend(d.borrow().waited.get(&k).into_iter().flatten()));
    }
    ready
}

/// Whether every call and member read among the unknowns `inside` has a case
/// for each receiver it can be dispatched on (`Dispatched`): one missing any
/// has no equation the solver can read without dispatching it.
pub fn sends_filled(inside: &[u32]) -> bool {
    let mut on = Dispatched::default();
    inside.iter().all(|k| has_its_cases(*k, &mut on))
}

/// `sends_filled` of the one unknown `k`.
fn has_its_cases(k: u32, on: &mut Dispatched) -> bool {
    let none = InHand { frame: None, filling: &|_| None };
    match with_aux(k, |a| a.op.cases().is_some()) {
        Some(true) => {
            let asked = on.of(k, &none).1;
            with_aux(k, |a| a.op.cases().is_none_or(|cases| asked.keys().all(|r| cases.iter().any(|(on, _)| on.answers(r))))) != Some(false)
        }
        _ => true,
    }
}

/// What reaches a call or member read missing a case, asked of many unknowns
/// between writes: each is walked once, and only as far as the first such.
#[derive(Default)]
struct Unfilled {
    on: Dispatched,
    found: HashMap<u32, bool>,
}

impl Unfilled {
    fn reached_from(&mut self, k: u32, walked: &mut u64) -> bool {
        let Unfilled { on, found } = self;
        walk_meets(k, found, walked, &mut |at, next| {
            if !is_unknown(at) {
                return false;
            }
            with_names(at, |ns| next.extend_from_slice(ns));
            !has_its_cases(at, on)
        })
    }
}

/// Solve the unknowns `inside` set aside (aux and deferred frames), whose
/// equations name nothing outside them: each one's least value.
pub fn solve_set_aside(inside: &[u32], order: &dyn TypeOrder, names: &dyn Fn(u32) -> GoesBy) -> Result<Vec<(u32, Option<InferredType>)>, Unspelled> {
    let auxes: Vec<(u32, Aux)> = AUX.with(|a| inside.iter().filter_map(|k| a.borrow().get(k).map(|x| (*k, x.clone()))).collect());
    let frames: Vec<(u32, InferredType)> = DEFERRED.with(|d| inside.iter().filter_map(|k| d.borrow().get(k).map(|b| (*k, b.clone()))).collect());
    let mut eqs: Vec<Equation> = frames.iter().map(|(k, b)| Equation { name: *k, term: EqTerm::Body(b) }).collect();
    eqs.extend(auxes.iter().map(|(k, a)| Equation { name: *k, term: EqTerm::Aux(a) }));
    solve_frames_named(&eqs, order, Untyped::Anything, names)
}

/// The equation a frame set aside for a later system was given.
pub fn deferred_body(name: u32) -> Option<InferredType> {
    DEFERRED.with(|d| d.borrow().get(&name).cloned())
}

/// The unknowns of the system of frame `name`.
pub fn system(name: u32, body: &InferredType) -> Vec<u32> {
    system_indexed(name, body)
}

/// The live unknowns whose equation names `n` (who holds whom).
pub fn holders_of(n: u32, out: &mut Vec<u32>) {
    AUX.with(|a| out.extend(a.borrow().held_by.get(&n).into_iter().flatten().copied()));
    DEFERRED.with(|d| out.extend(d.borrow().held_by.get(&n).into_iter().flatten().copied()));
}

/// `f` of the names a live unknown's equation holds (its own excepted for a
/// deferred frame), read in place; of none when `k` is no live unknown.
fn with_names<R>(k: u32, f: impl FnOnce(&[u32]) -> R) -> R {
    AUX.with(|a| DEFERRED.with(|d| {
        let (a, d) = (a.borrow(), d.borrow());
        f(a.names.get(&k).or_else(|| d.names.get(&k)).map_or(&[], Vec::as_slice))
    }))
}

/// Whether `k` is an unknown with an equation still set aside.
fn is_live(k: u32) -> bool {
    AUX.with(|a| a.borrow().names.contains_key(&k)) || is_deferred(k)
}

/// The unknowns `body` reaches, and those that hold one of them (or `name`)
/// and nothing outside, found over the who-holds-whom index.
fn system_indexed(name: u32, body: &InferredType) -> Vec<u32> {
    type Set = HashSet<u32>;
    let reached: Set = unsettled_reached(body).into_iter().collect();
    // What a stored row being read holds is its reader's to step, in order: a
    // call of the row on a value this system closes is made once the value is
    // there, whole.
    rows_hold_now();
    // The tables are read in place for the whole walk: a call visits about
    // a thousand candidates, and a copy of each one's names was the cost.
    READING.with(|r| AUX.with(|a| {
        DEFERRED.with(|d| {
            let (r, a, d) = (r.borrow(), a.borrow(), d.borrow());
            let holders_of = |n: u32, out: &mut Vec<u32>| {
                out.extend(a.held_by.get(&n).into_iter().flatten().copied());
                out.extend(d.held_by.get(&n).into_iter().flatten().copied());
            };
            let names_of = |k: u32| -> Option<&[u32]> { if a.standing.contains(&k) { return None; } a.names.get(&k).or_else(|| d.names.get(&k)).map(Vec::as_slice) };
            let seed = |n: &u32| *n == name || reached.contains(n);
            // Whether `k` reaches a name nothing here supplies (a frame open
            // elsewhere), past the system's own. The first one met settles it:
            // `found` keeps every unknown on the way there, or every one a
            // walk that met none visited.
            let mut found: HashMap<u32, bool> = HashMap::default();
            let mut leaves = |k: u32| -> bool {
                if let Some(&leaves) = found.get(&k) {
                    return leaves;
                }
                let mut from: HashMap<u32, u32> = HashMap::from_iter([(k, k)]);
                let mut stack = vec![k];
                while let Some(at) = stack.pop() {
                    // A question nobody has answered yet waits on its reader:
                    // solved with what it is asked of, it would read as
                    // anything and never be asked. A call being dispatched
                    // is of the system that dispatches it.
                    let mut out = a.map.get(&at).is_some_and(is_unanswered) || frame_open(at);
                    for &n in names_of(at).unwrap_or_default().iter().filter(|n| !seed(n)) {
                        match found.get(&n) {
                            Some(true) => out = true,
                            Some(false) => {}
                            None if from.contains_key(&n) => {}
                            None if names_of(n).is_some_and(|m| !m.is_empty()) => {
                                from.insert(n, at);
                                stack.push(n);
                            }
                            None => out = true,
                        }
                        if out {
                            break;
                        }
                    }
                    if out {
                        let mut on_the_way = at;
                        while found.insert(on_the_way, true) != Some(true) && on_the_way != k {
                            on_the_way = from[&on_the_way];
                        }
                        return true;
                    }
                }
                found.extend(from.into_keys().map(|n| (n, false)));
                false
            };
            // What holds the system and nothing outside it is of it, and what
            // holds that.
            let mut inside: Set = reached.clone();
            let mut stack: Vec<u32> = std::iter::once(name).chain(reached.iter().copied()).collect();
            let mut buf = Vec::new();
            while let Some(n) = stack.pop() {
                buf.clear();
                holders_of(n, &mut buf);
                for &k in &buf {
                    if !inside.contains(&k) && !a.standing.contains(&k) && !r.held.contains_key(&k) && !leaves(k) {
                        inside.insert(k);
                        stack.push(k);
                    }
                }
            }
            let mut v: Vec<u32> = inside.into_iter().collect();
            v.sort_unstable();
            v
        })
    }))
}

/// The live aux unknowns that hold `name` (directly or through other aux).
pub fn aux_holding(name: u32) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::default();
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

/// The unknowns a system solved: gone with it, and known to have a value.
pub fn forget_solved(names: &[u32]) {
    forget_aux(names);
    have_values(names.iter().copied());
}

/// This question gave each of `names` a value.
pub fn have_values(names: impl IntoIterator<Item = u32>) {
    AUX.with(|a| a.borrow_mut().solved.extend(names));
}

/// The unknowns `names` a stored row brought, once its answer names `answer`: those
/// neither they nor a frame set aside read, however far up, are gone. A
/// question the row asked is kept for the next to ask it (`Entry`), with what
/// its answer names.
pub fn forget_unread(names: &[u32], answer: &[u32]) {
    let (mut found, mut walked) = (HashMap::default(), 0);
    let gone: Vec<u32> = names.iter().copied().filter(|n| {
        !walk_meets(*n, &mut found, &mut walked, &mut |at, up| {
            holders_of(at, up);
            is_deferred(at) || answer.contains(&at)
        })
    }).collect();
    crate::util::query_budget::charge_work(walked);
    forget_aux(&gone);
}

/// Unknowns nothing asks for any more.
pub fn forget_aux(names: &[u32]) {
    AUX.with(|a| {
        let mut a = a.borrow_mut();
        for n in names {
            if *n >= a.given {
                a.remove(n);
                a.standing.remove(n);
            }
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
    /// Each equation's term, and whether it is an aux unknown's; the lists
    /// the values hold in more than one place follow them, each an unknown
    /// of its own (`Keyer::sharing`).
    eqs: Vec<(KTerm, bool)>,
    /// How many of `eqs` were asked for: the rest are the shared lists'.
    asked: usize,
    /// What each unknown a named recursion's shape became is the value of.
    shapes: Vec<(u32, DefName)>,
}

/// What an answer's recursions may be named by: what the asker names each
/// unknown (`names_of`), and what the recursions the system holds are
/// (`KTerm::recursion_names`).
#[derive(PartialEq, Eq)]
struct NamedBy {
    asked: Vec<GoesBy>,
    held: std::collections::BTreeSet<(u64, u32, DefName)>,
}

/// A system's answers, each unknown's by its position.
struct Solved {
    values: Vec<Option<InferredType>>,
    /// The names the answers' recursions were written by, under others they
    /// are other labels. `None` where no answer holds one.
    named_by: Option<NamedBy>,
}

impl From<Unlowered> for Unspelled {
    fn from(u: Unlowered) -> Unspelled {
        Unspelled::Foreign(u.0)
    }
}

/// An engine write's hops as the solver lays them (how it lands closing the
/// path, as `lay_closed` reads one).
fn write_path(hops: &[crate::model::file_analysis::WriteKey], how: Lands) -> Vec<crate::solver::graph::Step> {
    let mut path = Vec::with_capacity(hops.len() + 1);
    path.extend(hops.iter().map(|h| crate::solver::graph::Step::W(crate::model::file_analysis::solver_write_hop(h))));
    if how.replaces {
        path.push(crate::solver::graph::Step::W(crate::solver::graph::Hop::Replaces));
    }
    if how.form == crate::model::file_analysis::ListForm::Values {
        path.push(crate::solver::graph::Step::W(crate::solver::graph::Hop::ByValue));
    }
    path
}

/// The escapes `by` as the solver lays them.
fn escape_paths(by: &Escapes) -> Vec<Vec<crate::solver::graph::Step>> {
    crate::solver::graph::one_write_each(by.ways().iter().map(|(hops, replaces)| write_path(hops, Lands::by_reference(*replaces))).collect())
}

/// A write of a slot: where it goes, and what it lays there.
type SlotWrite<'w> = (&'w [crate::model::file_analysis::WriteKey], Option<KTerm>);

/// The writes of one slot with those at the places of one list as writes at
/// one place: `$l->[1] = v` and `$l->[2] = w` leave a list of either, as laid
/// one by one, for each is a copy of the list.
///
/// They run in any order and any number of times, and one past the first place
/// finds nothing there and makes a list of unknown length. Written into that
/// list every write lands on each of its places, whichever it names. A write
/// that makes nothing (an escape, a `delete`) does not make the list so, and
/// one from the end is another place.
fn one_place_each(writes: &mut [(Vec<crate::model::file_analysis::WriteKey>, Option<KTerm>)]) {
    use crate::model::file_analysis::WriteKey;
    let deepest = writes.iter().map(|(hops, _)| hops.len()).max().unwrap_or(0);
    for at in 0..deepest {
        let grown: HashSet<Vec<WriteKey>> = writes
            .iter()
            .filter(|(hops, value)| matches!(hops.get(at), Some(WriteKey::Index(i)) if *i > 0) && makes(hops, value))
            .map(|(hops, _)| hops[..at].to_vec())
            .collect();
        if grown.is_empty() {
            continue;
        }
        for (hops, _) in writes.iter_mut() {
            if matches!(hops.get(at), Some(WriteKey::Index(i)) if *i >= 0) && grown.contains(&hops[..at]) {
                hops[at] = WriteKey::Index(1);
            }
        }
    }
}

/// Whether a write makes something where nothing stands, by its path alone.
fn makes(hops: &[crate::model::file_analysis::WriteKey], value: &Option<KTerm>) -> bool {
    crate::model::witnesses::mutation_extension::vivify(hops, value.as_ref().map(|_| &InferredType::Unknown), true).is_some()
}

/// The arms the writes add to the value `me` they are laid on, each any number
/// of times and in any order.
///
/// A write under a named key says nothing of the other keys, so all of them
/// are one hash: under each key what its own writes leave, an unknown of its
/// own where one of them goes by what stands there. Laid on the whole value,
/// each would be a copy of it. `open`: the hash may be the one another write
/// fills, so its other keys hold anything.
fn lay_writes(k: &mut Keyer, me: &KTerm, writes: Vec<SlotWrite>, open: bool) -> Vec<KTerm> {
    crate::util::stack::with_stack_headroom(|| lay_writes_here(k, me, writes, open))
}

fn lay_writes_here(k: &mut Keyer, me: &KTerm, writes: Vec<SlotWrite>, open: bool) -> Vec<KTerm> {
    use crate::model::file_analysis::{ListForm, SolverConst as C, WriteKey};
    use crate::model::witnesses::mutation_extension::named_keys;
    use crate::solver::graph::Step;
    let any = || KTerm::Const(C::Unknown);
    let one = |mut ts: Vec<KTerm>| if ts.len() == 1 { ts.remove(0) } else { KTerm::Join(ts) };
    let mut under: std::collections::BTreeMap<&str, Vec<SlotWrite>> = Default::default();
    // Those under named keys of one place of a list: one hash there, as those
    // under named keys of the slot are.
    let mut listed: Vec<(&WriteKey, Vec<SlotWrite>)> = Vec::new();
    let mut listed_at: HashMap<&WriteKey, usize> = HashMap::default();
    // The others, one for each place: what two leave in one is what either
    // value would.
    let mut placed: Vec<(Vec<Step>, Vec<KTerm>)> = Vec::new();
    let mut at: HashMap<Vec<Step>, usize> = HashMap::default();
    let mut place = |path: Vec<Step>, value: KTerm| {
        let i = *at.entry(path.clone()).or_insert_with(|| {
            placed.push((path, Vec::new()));
            placed.len() - 1
        });
        placed[i].1.push(value);
    };
    let mut edits = Vec::new();
    for (hops, value) in writes {
        match (hops.split_first(), value) {
            (Some((WriteKey::Hash(key), below)), value) if makes(hops, &value) => under.entry(key.as_str()).or_default().push((below, value)),
            (Some((hop @ (WriteKey::Index(_) | WriteKey::AnyIndex), below)), value) if named_keys(below).is_some() && makes(below, &value) => {
                let i = *listed_at.entry(hop).or_insert_with(|| {
                    listed.push((hop, Vec::new()));
                    listed.len() - 1
                });
                listed[i].1.push((below, value));
            }
            (_, None) => edits.push(write_path(hops, Lands::default())),
            (_, Some(value)) => place(write_path(hops, Lands::default()), value),
        }
    }
    for (hop, below) in listed {
        // one of them alone is written into what stands there
        if below.iter().all(|(hops, _)| *hops == below[0].0) {
            for (hops, value) in below {
                let path = [std::slice::from_ref(hop), hops].concat();
                place(write_path(&path, Lands::default()), value.unwrap_or(KTerm::Const(C::NoValue)));
            }
            continue;
        }
        let made = one(lay_writes(k, me, below, false));
        place(write_path(std::slice::from_ref(hop), Lands::default()), made);
    }
    let edits = crate::solver::graph::one_write_each(edits).into_iter().map(|path| (path, KTerm::Const(C::NoValue)));
    let laid = placed.into_iter().map(|(path, values)| (path, one(values))).chain(edits);
    let mut arms: Vec<KTerm> = laid.map(|(path, value)| KTerm::Extend(Box::new(me.clone()), path, Box::new(value))).collect();
    if under.is_empty() {
        return arms;
    }
    // A key only some of the writes make may be missing, or hold what the
    // hash the others make does there, which other writes may fill too.
    let some = under.len() > 1;
    let mut keys = Vec::with_capacity(under.len());
    for (key, writes) in under {
        let (set, below): (Vec<SlotWrite>, Vec<SlotWrite>) = writes.into_iter().partition(|(hops, _)| hops.is_empty());
        let mut held: Vec<KTerm> = set.into_iter().map(|(_, v)| v.unwrap_or_else(any)).collect();
        if below.iter().all(|(hops, _)| named_keys(hops).is_some()) {
            held.extend((!below.is_empty()).then(|| lay_writes(k, me, below, open)).into_iter().flatten());
        } else {
            for (hops, value) in below.iter().filter(|(hops, _)| !matches!(hops.first(), Some(WriteKey::Hash(_)))) {
                if !makes(hops, value) {
                    held.push(any());
                    continue;
                }
                // what it holds is the write's own value, on nothing
                held.push(KTerm::Extend(Box::new(KTerm::Const(C::Hope)), write_path(hops, Lands::default()), Box::new(value.clone().unwrap_or(KTerm::Const(C::NoValue)))));
                // a computed key makes a hash, which other writes may fill
                if let Some(WriteKey::AnyKey) = hops.first() {
                    held.push(KTerm::Hash { form: u8::from(ListForm::Ref), keys: Vec::new(), rest: Some(Box::new((any(), any()))) });
                }
            }
            let (here, slot) = k.own_unknown();
            held.push(KTerm::Read(Box::new(me.clone()), vec![Step::UnderKey(key.to_string())]));
            held.extend(lay_writes(k, &here, below, open));
            k.is(slot, KTerm::Join(held));
            held = vec![here];
        }
        if some {
            held.extend(open.then(any).into_iter().chain([KTerm::Const(C::Hope)]));
        }
        keys.push((key.to_string(), one(held)));
    }
    arms.push(KTerm::Hash { form: u8::from(ListForm::Ref), keys, rest: open.then(|| Box::new((any(), any()))) });
    arms
}

/// An equation as the solver reads it.
enum Lowered {
    Whole(KTerm),
    /// It may be each of these, and be given more: one for each case of an
    /// operation dispatched on what its base is, or for each arm of a body.
    Grows(Vec<KTerm>),
}

impl Lowered {
    fn arms(&self) -> &[KTerm] {
        match self {
            Lowered::Whole(t) => std::slice::from_ref(t),
            Lowered::Grows(arms) => arms,
        }
    }
}

/// The equation `e`, its values lowered by `k`.
fn lowered(k: &mut Keyer, e: &Equation) -> Result<Lowered, Unspelled> {
    use crate::model::file_analysis::SolverConst as C;
    use crate::solver::graph::{PStep, Step};
    let a = match e.term {
        EqTerm::Body(t) => return Ok(Lowered::Whole(k.term(t)?)),
        EqTerm::Aux(a) => a,
    };
    if let Some((on, cases)) = CasesOn::of(k, a)? {
        let mut arms = Vec::with_capacity(cases.len() + 1);
        for (receiver, answer) in cases {
            arms.extend(on.arm(k, receiver, answer.as_ref())?);
        }
        arms.push(on.beside);
        return Ok(Lowered::Grows(arms));
    }
    // What a write lays, as the slot holds it.
    let stored = |t: KTerm| KTerm::Read(Box::new(t), vec![Step::P(PStep::Stored)]);
    let base = k.term(&a.base)?;
    let itself = InferredType::pending(e.name);
    Ok(Lowered::Whole(match &a.op {
        AuxOp::Extend { hops, value, how } => {
            let path = write_path(hops, *how);
            let value = match value {
                Some(v) => stored(k.term(v)?),
                None => KTerm::Const(C::NoValue),
            };
            KTerm::Extend(Box::new(base), path, Box::new(value))
        }
        AuxOp::Project(step) => {
            KTerm::Read(Box::new(base), vec![Step::P(crate::model::file_analysis::projection_step(step))])
        }
        AuxOp::Relay { writes } => {
            let me = k.term(&itself)?;
            let mut laid = Vec::with_capacity(writes.len());
            for (hops, value) in writes {
                let value = value.as_ref().map(|v| k.term(v).map(stored)).transpose()?;
                laid.push((hops.clone(), value));
            }
            one_place_each(&mut laid);
            let laid = laid.iter_mut().map(|(hops, value)| (&hops[..], value.take())).collect();
            let mut arms = vec![base];
            arms.extend(lay_writes(k, &me, laid, true));
            KTerm::Join(arms)
        }
        AuxOp::Opened { by } => {
            let me = k.term(&itself)?;
            let opened = escape_paths(by).into_iter().map(|path| KTerm::Extend(Box::new(me.clone()), path, Box::new(KTerm::Const(C::NoValue))));
            KTerm::Join(std::iter::once(base).chain(opened).collect())
        }
        AuxOp::When { holds, value } => KTerm::When(Box::new(base), holds.guard(), Box::new(k.term(value)?)),
        AuxOp::Reference { hash } => KTerm::Read(Box::new(base), vec![Step::P(PStep::Reference(*hash))]),
        AuxOp::Settled(on) => {
            let mut to = vec![k.term(&on.object)?];
            if !on.args.is_empty() {
                let slots = on.args.iter().map(|a| k.term(a)).collect::<Result<_, _>>()?;
                let passed = KTerm::Seq { form: 1, slots, rest: 0 };
                let any = KTerm::Value(InferredType::ClassName(crate::model::file_analysis::ObjectOf::or_below(&on.own)));
                to.push(KTerm::When(Box::new(passed), crate::solver::graph::Guard::Holds(on.own.clone()), Box::new(any)));
            }
            KTerm::Settled(Box::new(base), on.own.clone(), Box::new(KTerm::Join(to)))
        }
        // A question nobody answered yet may answer anything.
        AuxOp::Ask(ask) => k.term(ask.answer.as_ref().unwrap_or(&InferredType::Unknown))?,
        AuxOp::Send(_) | AuxOp::Member(_) | AuxOp::Blessed(_) => unreachable!("an operation with cases"),
    }))
}

/// What the cases of an operation are read by.
struct CasesOn {
    /// What each case's receiver is looked for in.
    asked: KTerm,
    /// What a case nobody answers may be; `None` where it is no arm.
    unanswered: Option<InferredType>,
    /// What the operation gives beside its cases.
    beside: KTerm,
}

impl CasesOn {
    /// With the cases; `None` for an operation that has none.
    fn of<'a>(k: &mut Keyer, a: &'a Aux) -> Result<Option<(CasesOn, &'a Cases)>, Unspelled> {
        use crate::solver::graph::{Guard, PStep, Step};
        let Some(cases) = a.op.cases() else { return Ok(None) };
        let base = k.term(&a.base)?;
        let uncased = |asked: &KTerm| KTerm::When(Box::new(asked.clone()), Guard::Uncased, Box::new(KTerm::Value(InferredType::Unknown)));
        let on = match &a.op {
            // The parts the shapes hold, and what each class answers for its
            // own; a receiver answering nothing is no arm, as the registry's
            // read drops it.
            AuxOp::Member(read) => {
                let step = crate::model::file_analysis::projection_step(&read.step);
                CasesOn {
                    asked: KTerm::Read(Box::new(base.clone()), vec![Step::P(PStep::Untold(Box::new(step.clone())))]),
                    unanswered: read.step.class_untold(),
                    beside: KTerm::Read(Box::new(base), vec![Step::P(PStep::Unblessed), Step::P(step)]),
                }
            }
            AuxOp::Blessed(_) => CasesOn { beside: uncased(&base), asked: base, unanswered: Some(InferredType::Unknown) },
            // A call the engine answers nothing for may answer anything: the
            // top, never the bottom.
            AuxOp::Send(_) => {
                let asked = KTerm::Read(Box::new(base), vec![Step::P(PStep::Invocant)]);
                CasesOn { beside: uncased(&asked), asked, unanswered: Some(InferredType::Unknown) }
            }
            AuxOp::Extend { .. } | AuxOp::Project(_) | AuxOp::Reference { .. } | AuxOp::Ask(_) | AuxOp::Relay { .. } | AuxOp::Opened { .. } | AuxOp::When { .. } | AuxOp::Settled(_) => return Ok(None),
        };
        Ok(Some((on, cases)))
    }

    /// The arm of the case `receiver`, answering `answer`.
    fn arm(&self, k: &mut Keyer, receiver: &Receiver, answer: Option<&InferredType>) -> Result<Option<KTerm>, Unspelled> {
        let Some(answer) = answer.or(self.unanswered.as_ref()) else { return Ok(None) };
        Ok(Some(KTerm::When(Box::new(self.asked.clone()), receiver.guard(), Box::new(k.term(answer)?))))
    }
}

impl SysKey {
    /// The system of `eqs` (`lab/IR.md`: one SCC of every equation).
    pub fn of(eqs: &[Equation<'_>], rules: LangRules) -> Result<SysKey, Unspelled> {
        let names: HashMap<u32, u32> = eqs.iter().enumerate().map(|(i, e)| (e.name, i as u32)).collect();
        let mut k = Keyer::sharing(&names, eqs.len() as u32);
        k.count_lists(&eqs.iter().flat_map(|e| e.term.values()).collect::<Vec<_>>());
        let mut out = Vec::with_capacity(eqs.len());
        for e in eqs {
            let term = match lowered(&mut k, e)? {
                Lowered::Whole(t) => t,
                Lowered::Grows(arms) => KTerm::Join(arms),
            };
            out.push((term, matches!(e.term, EqTerm::Aux(_))));
        }
        out.extend(k.shared_eqs().into_iter().map(|t| (t, true)));
        Ok(SysKey { rules, eqs: out, asked: eqs.len(), shapes: k.shape_names() })
    }

    /// The names this system's answers are written by, `asked` the asker's.
    fn named_by(&self, asked: Vec<GoesBy>) -> NamedBy {
        let mut held = Default::default();
        self.eqs.iter().for_each(|(t, _)| t.recursion_names(&mut held));
        NamedBy { asked, held }
    }

    /// Type nodes the key holds.
    fn nodes(&self) -> u64 {
        self.eqs.iter().map(|(t, _)| t.nodes()).sum()
    }

    /// What those nodes take in memory, an estimate.
    fn bytes(&self) -> usize {
        self.eqs.iter().map(|(t, _)| t.bytes()).fold(0, usize::saturating_add)
    }

    /// Type nodes the key's values are written out, each shared list at
    /// every place it stands, as an answer prints them. Past
    /// `WRITE_SIZE_BOUND` that is only sharing unfolding: the nodes held.
    fn printed(&self) -> u64 {
        let terms: Vec<&KTerm> = self.eqs[..self.asked].iter().map(|(t, _)| t).collect();
        let shared: Vec<&KTerm> = self.eqs[self.asked..].iter().map(|(t, _)| t).collect();
        let total = printed(&terms, &shared, self.asked as u32);
        total.min(self.nodes().max(WRITE_SIZE_BOUND as u64))
    }

    /// A lazy right side is named by its number in this query's table, so
    /// a system holding one is this query's alone: never kept for another.
    fn holds_lazy(&self) -> bool {
        self.eqs.iter().any(|(t, _)| t.holds_lazy())
    }

    /// The system solved: every unknown's answer by its position, the work
    /// charged to the asker's query (`Store::charge`).
    /// `names`: what each unknown asked for is the value of (`names_of`),
    /// asked only where an answer holds a recursion.
    fn run(&self, untyped: Untyped, names: &dyn Fn() -> Vec<GoesBy>) -> Result<Solved, Refusal> {
        use crate::solver::solve::{solve_system, Solver, System};
        // An answer may be as large as what the equations hold, and a print
        // past that is only its shared parts unfolding: as every seam that
        // reads a value back (`ValueStore::join`), the budget is
        // `print_room`.
        let print_budget = crate::solver::graph::print_room(self.printed() as usize, self.eqs.iter().any(|(t, _)| t.runs_list_op()));
        let cfg = crate::solver::graph::SolveConfig { rules: self.rules, print_budget, ..crate::solver::graph::SolveConfig::new(&crate::model::file_analysis::SOLVER_RULES) };
        let mut store = crate::solver::graph::Store::with_config(cfg);
        let mut sys = System::default();
        let mut labels = HashMap::default();
        let lowered = {
            let mut lower = Lower::new(&mut store);
            for (i, (t, aux)) in self.eqs.iter().enumerate() {
                let i = i as u32;
                sys.unknowns.push(i);
                sys.rank.insert(i, i as usize);
                labels.insert(i, if *aux { format!("aux{i}") } else { format!("frame{i}") });
                sys.eqs.insert(i, lower.term(t));
            }
            if lower.refused {
                return Err(Refusal::Refused("a value with no spelling".into()));
            }
            lower.into_memo()
        };
        let mut solver = Solver::new(&mut store);
        solver.labels = labels;
        let sol = solve_system(&mut solver, &sys, None);
        drop(solver);
        if store.spent() {
            return Err(Refusal::Spent);
        }
        let seen = store.lazy_seen();
        if untyped == Untyped::Refused && !seen.is_empty() {
            return Err(Refusal::Lazy(seen));
        }
        // Every unknown asked for is printed as the value of its own root (what names
        // a def of a recursion it is).
        let roots: Vec<N> = sys.unknowns[..self.asked].iter().map(|x| sol.get(x).copied().unwrap_or(store.unknown)).collect();
        let shapes: Vec<(N, DefName)> = self.shapes.iter().filter_map(|(x, n)| Some((*sol.get(x)?, n.clone()))).collect();
        let named_by = std::cell::OnceCell::new();
        let asked = || named_by.get_or_init(|| self.named_by(names())).asked.clone();
        let each = |f: &mut dyn FnMut(Option<&KTerm>)| self.eqs.iter().for_each(|(t, _)| f(Some(t)));
        let read_by = crate::solver::value::named::Names::of_system(&each, self.asked, &self.shapes, &asked);
        let values = lowered.read_back(&mut store, &roots, &read_by, &shapes);
        // printing settles what the solve made, which the budget may stop
        if store.spent() {
            return Err(Refusal::Spent);
        }
        if store.stats.print_cut > 0 {
            crate::util::ghost_stats::count("solver.print_cut");
        }
        // A recursion the system came with may name one of an answer alone.
        let named_by = named_by.into_inner().or_else(|| lowered.met_names().then(|| self.named_by(names())));
        Ok(Solved { values, named_by })
    }
}

/// A write on a value no unknown names, laid by the solver's write
/// (`graph.rs` `write_one`), the only one there is. `Closed::Declined` where
/// either side holds a name (the solver takes it as an aux term) or has no
/// spelling.
pub fn write_closed(
    base: &InferredType,
    hops: &[crate::model::file_analysis::WriteKey],
    value: Option<&InferredType>,
    how: Lands,
    order: &dyn crate::model::file_analysis::TypeOrder,
) -> Closed {
    if !base.passes_named().is_empty() || value.is_some_and(|v| !v.passes_named().is_empty()) {
        return Closed::Declined;
    }
    let rules = lang_rules(order);
    // A write is a function of its four inputs and the language's rule, and
    // a value written once is written again at every read that lays it: the
    // solve memo keeps the answer by the inputs themselves, so a write laid
    // before costs a hash of them, never the wire.
    lay_closed(base, value, hops, how, rules)
}

/// What `step` reads off `base`, by the solver's read (`graph.rs`
/// `project_val`): the one part read, so a base the registry holds closed
/// and one the solver holds by name never answer two ways. What a class
/// answers through its members is the asker's to join in
/// (`ProjectionStep::asks_the_class`). `None` where the base holds a name,
/// or the store cannot hold or print the answer.
pub fn read_closed(base: &InferredType, step: &crate::model::witnesses::ProjectionStep, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<InferredType> {
    if !base.passes_named().is_empty() {
        crate::util::ghost_stats::count("read.native_held");
        return None;
    }
    let mut path = Vec::new();
    if step.asks_the_class() {
        path.push(crate::solver::graph::Step::P(crate::solver::graph::PStep::Unblessed));
    }
    path.push(crate::solver::graph::Step::P(crate::model::file_analysis::projection_step(step)));
    let v = crate::solver::value::join::part_in_store(base, &path, order);
    if v.is_none() {
        crate::util::ghost_stats::count("read.native_declined");
    }
    v
}

/// The objects of `base` whose class says what `step` reads off them, each as
/// its class alone: every one nothing is known of inside, and every one whose
/// inside is not sure of the part.
pub fn untold(base: &InferredType, step: &crate::model::witnesses::ProjectionStep, order: &dyn crate::model::file_analysis::TypeOrder) -> InferredType {
    use crate::solver::graph::{PStep, Step};
    let holds_something = |t: &InferredType| t.receiver_arms().iter().any(|a| a.inside().is_some());
    if !holds_something(base) {
        return base.clone();
    }
    let part = PStep::Untold(Box::new(crate::model::file_analysis::projection_step(step)));
    crate::solver::value::join::part_in_store(base, &[Step::P(part)], order).unwrap_or_else(|| base.clone().classes_alone(order))
}

/// What a list op reads (`PStep::List`): its source, or for `map` the pair
/// of its source and what one pass gives. An operand whose syntax gives one
/// value (`map $_, …`, `(undef) x 2`) is a list of that one, typed or not;
/// any other gives the values its own value says.
pub fn list_term(
    source: (InferredType, crate::model::file_analysis::EntryGives),
    op: crate::model::file_analysis::ListOp,
    pass: Option<(InferredType, crate::model::file_analysis::EntryGives)>,
) -> InferredType {
    use crate::model::file_analysis::{EntryGives, Held, ListForm, ListOp, Seq, SharedSeq};
    let list = |slots: Vec<InferredType>, form| InferredType::Sequence(Seq::tuple(SharedSeq::new(slots.into_iter().map(Held::new).collect()), form));
    let values = |(t, gives): (InferredType, EntryGives)| match gives {
        EntryGives::One if !t.is_never() => list(vec![t.stored()], ListForm::Values),
        _ => t,
    };
    match op {
        ListOp::Map | ListOp::IfAny => {
            let pass = pass.map_or(InferredType::Unknown, values);
            InferredType::Sequence(Seq::new(vec![Held::new(values(source))], vec![Held::new(pass)], ListForm::Ref))
        }
        ListOp::Keys | ListOp::Values | ListOp::Each | ListOp::EachPair | ListOp::Pick | ListOp::Run { .. } => source.0,
        ListOp::Grep | ListOp::Sort | ListOp::Reverse | ListOp::Repeat(_) | ListOp::Cut { .. } => values(source),
    }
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
    /// them and writes again (`extend_in_place_typing`).
    Lazy(Vec<String>),
    /// A value past what the store holds or prints: the write lands on it
    /// untold (`mutation_extension::extend_in_place_typing`).
    Declined,
}

/// Types a right side put off (`LazyRhs`) for a write that looks into it
/// (`Closed::Lazy`): the asker's chase forcing it.
pub type TypeLazy<'a> = &'a mut dyn FnMut(&crate::model::witnesses::RightSides) -> InferredType;

/// The right side `x` is, where it is one of `names` (`Closed::Lazy`).
pub fn lazy_named<'t>(x: &'t InferredType, names: &[String]) -> Option<&'t crate::model::witnesses::RightSides> {
    match x {
        InferredType::Lazy(l) if crate::model::file_analysis::opaque_text(x).is_some_and(|t| names.contains(&t)) => Some(l),
        _ => None,
    }
}

/// `base` after the escapes `by`, each of which may have run: `base` joined with what each leaves, in one question to
/// the solver. `None` where the solver cannot hold the value: an unknown
/// named in it, or a right side put off that a write looks into.
pub fn opened_closed(base: &InferredType, by: &Escapes, order: &dyn crate::model::file_analysis::TypeOrder) -> Option<InferredType> {
    if !base.passes_named().is_empty() || crate::model::file_analysis::printed_size(base) > WRITE_SIZE_BOUND {
        return None;
    }
    crate::solver::value::join::opened_in_store(base, &escape_paths(by), order)
}

/// `write_closed`'s write, laid by the solver.
fn lay_closed(base: &InferredType, value: Option<&InferredType>, hops: &[crate::model::file_analysis::WriteKey], how: Lands, rules: LangRules) -> Closed {
    let path = write_path(hops, how);
    // The write widens nothing: the joins its answer meets do.
    use crate::model::file_analysis::printed_size;
    use crate::solver::value::store::{charge, ValueStores, Written};
    let cfg = crate::solver::graph::SolveConfig { width_cap: usize::MAX, rules, ..crate::solver::graph::SolveConfig::new(&crate::model::file_analysis::SOLVER_RULES) };
    let mut looks_into = Vec::new();
    let out = crate::solver::value::focus::written(base, path, value, cfg.rules.list_into_map, &mut |base, path, value| {
        // The solver holds a value as a tree, so a value held shared here
        // (literals each holding the one before twice) unfolds as 2^n on the
        // way in and again on the way out; past a bound the write is declined.
        // TODO(shared-print): take and print shared lists as the wire's `Ref`s
        // so a shared value is one node.
        let size = printed_size(base).saturating_add(value.map_or(0, printed_size));
        if size > WRITE_SIZE_BOUND {
            crate::util::ghost_stats::count("extend.native_too_big");
            return None;
        }
        // A write under a computed key lands on every key there is, so the
        // answer holds the value as many times as the hash has keys: it is
        // told up to what a question may hold.
        let budget = size + path.len() + WRITE_SIZE_BOUND;
        let written = crate::model::witnesses::registry::with_scope_held(|stores: &mut ValueStores<crate::model::file_analysis::EngineKinds>| stores.with(cfg.clone(), |store| store.write(base, path.to_vec(), value, budget)));
        let out = match written {
            Written::Value(v) => v,
            Written::Refused => None,
            Written::Lazy(names) => {
                looks_into = names;
                None
            }
            Written::Cut => {
                crate::util::ghost_stats::count("extend.native_print_cut");
                None
            }
        };
        charge(&[base].into_iter().chain(value).collect::<Vec<_>>(), out.as_ref());
        out
    });
    match out {
        _ if !looks_into.is_empty() => Closed::Lazy(looks_into),
        Some(v) => Closed::Laid(v),
        None => Closed::Declined,
    }
}

/// Type nodes (`printed_size`) a closed write may take in, and may add to
/// what it took in (`write_closed`).
const WRITE_SIZE_BOUND: usize = 1 << 14;

/// The least solution of the frames' equations, per frame name, as engine
/// types. `None` for a frame is the bottom (no value: the frame never ends).
#[cfg(test)]
pub fn solve_frames(eqs: &[Equation<'_>], order: &dyn TypeOrder) -> Result<Vec<(u32, Option<InferredType>)>, Unspelled> {
    solve_frames_named(eqs, order, Untyped::Anything, &|_| GoesBy::by(None))
}

/// What names unknown `name`: its own name, or, for a write on a value held
/// by name, the name of that value (`$n` after `$n->{tail} = $n` is `$n`).
fn goes_by(name: u32, names: &dyn Fn(u32) -> GoesBy) -> GoesBy {
    let mut called = names(name);
    let mut at = name;
    // A chain of writes on one value; bounded, as every aux was minted on
    // an older name.
    for _ in 0..64 {
        match aux_of(at) {
            Some(Aux { base: InferredType::Pending { pass }, op: AuxOp::Extend { .. } }) if called.name.is_none() => at = pass,
            _ => break,
        }
        called.name = names(at).name;
    }
    called
}

fn names_of(eqs: &[Equation<'_>], names: &dyn Fn(u32) -> GoesBy) -> Vec<GoesBy> {
    eqs.iter().map(|e| goes_by(e.name, names)).collect()
}

pub fn solve_frames_named(eqs: &[Equation<'_>], order: &dyn TypeOrder, untyped: Untyped, names: &dyn Fn(u32) -> GoesBy) -> Result<Vec<(u32, Option<InferredType>)>, Unspelled> {
    let key = crate::util::ghost_stats::timed("solver.key", || SysKey::of(eqs, lang_rules(order)))?;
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
    let every = solve_memo::solved(&key, &|| names_of(eqs, names), |names| {
        crate::util::ghost_stats::timed("solver.run", || key.run(untyped, names)).map_err(|r| match r {
            Refusal::Lazy(names) => Unspelled::Lazy(names),
            Refusal::Refused(m) => Unspelled::Refused(m),
            Refusal::Spent => {
                crate::util::ghost_stats::count("solver.spent");
                Unspelled::Spent
            }
        })
    })?;
    Ok(eqs.iter().map(|e| e.name).zip(every.values.iter().cloned()).collect())
}

/// Systems solved by their equations alone. A system is a pure function of
/// its key (`SysKey`), which names its unknowns by position, never by the
/// engine's names for them; the same body asked under keys it does not read is the same system under
/// other names (openfoodfacts: one 187-unknown hash system solved 8 times).
/// Only systems big enough to cost more than the key does are kept; what the
/// memo holds is capped, keys and answers, and it starts afresh past the cap.
mod solve_memo {
    use super::*;
    use std::sync::{Arc, Mutex, OnceLock};

    const MIN_EQUATIONS: usize = 16;
    const MAX_BYTES: usize = 64 << 20;

    type Every = Arc<Solved>;

    /// What a solve charged its query's meter, work and bytes
    /// (`Store::charge`): a hit charges it again, so where a query is cut
    /// never turns on whether another query solved the system first.
    type Charged = crate::util::query_budget::Cost;

    #[derive(Default)]
    struct Memo {
        solved: HashMap<SysKey, (Every, Charged)>,
        bytes: usize,
    }

    /// What an entry holds: its key and its answers.
    pub(super) fn held_bytes(k: &SysKey, e: &Solved) -> usize {
        k.bytes().saturating_add(crate::solver::value::lower::held_bytes(e.values.iter().flatten()))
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

    /// The answers of `k`, solved where none are held. `names` is what the
    /// asker names each unknown: answers that hold a recursion are held for
    /// askers who name it alike, and hold recursions named alike.
    pub(super) fn solved(k: &SysKey, names: &dyn Fn() -> Vec<GoesBy>, solve: impl FnOnce(&dyn Fn() -> Vec<GoesBy>) -> Result<Solved, Unspelled>) -> Result<Every, Unspelled> {
        let Some(m) = memo().filter(|_| k.asked >= MIN_EQUATIONS && !k.holds_lazy()) else { return solve(names).map(Arc::new) };
        let held = m.lock().unwrap_or_else(|e| e.into_inner()).solved.get(k).cloned();
        let hit = held.filter(|(e, _)| e.named_by.as_ref().is_none_or(|by| *by == k.named_by(names())));
        if let Some((e, _)) = hit.filter(|(_, cost)| replay(*cost)) {
            crate::util::ghost_stats::count("solver.memo.hit");
            return Ok(e);
        }
        crate::util::ghost_stats::count("solver.memo.miss");
        let (e, cost) = crate::util::query_budget::measure(|| solve(names));
        let e = Arc::new(e?);
        // Outside a query nothing is charged, so the charge a hit replays is unknown.
        if !crate::util::query_budget::metering() {
            return Ok(e);
        }
        let held = held_bytes(k, &e);
        let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
        if g.bytes + held > MAX_BYTES {
            *g = Memo::default();
        }
        if g.solved.insert(k.clone(), (Arc::clone(&e), cost)).is_none() {
            g.bytes += held;
        }
        Ok(e)
    }
}

#[cfg(test)]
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

#[cfg(test)]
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

    /// `sub f { return [g(), g(), ..] }`, each `g` one only the reader's index
    /// can answer. The reader is left a small `f` to solve, and a large one is
    /// solved where its frame closes: every question on it would solve it again.
    #[test]
    fn a_frame_too_large_for_its_reader_is_solved_where_it_closes() {
        use crate::model::file_analysis::{ListForm, Seq};
        let ask = |n: u32| {
            let handed = crate::model::witnesses::reducers::Handed::NONE;
            let ask = AskCall { question: Question::HoldsIf(vec![n].into()), args: Default::default(), arity: crate::model::witnesses::ArgCount::NoCall, demand: handed, on_receiver: false, answer: None, otherwise: None };
            mint_aux(InferredType::String, AuxOp::Ask(Box::new(ask)))
        };
        let close = |asks: usize| {
            let _scope = Scope::enter();
            let slots: Vec<InferredType> = (0..asks as u32).map(ask).collect();
            defer_frame(1, InferredType::Sequence(Seq::tuple(slots.into(), ListForm::Ref)));
            let closed = set_aside_closed().map(|(k, ..)| k);
            forget_aux(&[1]);
            closed
        };
        assert_eq!(close(MOST_LEFT_OPEN), None);
        assert_eq!(close(MOST_LEFT_OPEN + 1), Some(1));
    }

    /// `[String, Numeric]` is three nodes, in the key and again in the answer.
    #[test]
    fn a_solved_system_is_charged_for_its_answers_too() {
        let t = ty(json!({ "Sequence": { "form": 0, "rest": null, "slots": { "Def": ["String", "Numeric"] } } }));
        let k = SysKey::of(&[Equation { name: 1, term: EqTerm::Body(&t) }], LangRules::PERL).ok().expect("spelled");
        let answers = Solved { values: vec![Some(t)], named_by: None };
        assert_eq!(solve_memo::held_bytes(&k, &answers), 6 * std::mem::size_of_val(answers.values[0].as_ref().unwrap()));
    }

    fn hold(pass: u32) -> Value {
        json!({ "Pending": { "pass": pass } })
    }

    /// `my $n = 'a'; $n = [$n] while ...;` closes as a list nested in itself
    /// or the string: the least solution, not a depth the rounds stopped at.
    #[test]
    fn a_frame_holding_itself_solves_to_its_least_value() {
        let t = ty(json!({ "Union": ["String", { "Sequence": { "form": 0, "rest": null, "slots": { "Def": [hold(7)] } } }] }));
        let out = solve_frames(&[Equation { name: 7, term: EqTerm::Body(&t) }], &crate::model::file_analysis::Unordered).expect("spelled");
        let (name, v) = &out[0];
        assert_eq!(*name, 7);
        let v = v.as_ref().expect("a value");
        assert!(format!("{v:?}").contains("String"), "{v:?}");
    }

    /// A frame that waits on a free name stands. What it holds that waits on
    /// nothing is still solved, once, and then let go.
    #[test]
    fn a_part_that_waits_on_nothing_leaves_a_system_that_stands() {
        let _scope = Scope::enter();
        let part = |of: InferredType| {
            let t = mint_aux(of, AuxOp::Opened { by: [(vec![crate::model::file_analysis::WriteKey::Unknown], false)].into_iter().collect() });
            (t.passes_named()[0], t)
        };
        let (closed, a) = part(InferredType::ClassName("A".into()));
        let (waits, b) = part(free(0));
        let body = ty(json!({ "Union": [hold(7), a, b] }));
        defer_frame(7, body.clone());
        assert!(stand(7, &body));
        assert!([7, closed, waits].into_iter().all(is_standing));
        REREAD.with(|r| r.borrow_mut().insert(closed));
        assert_eq!(set_aside_closed().map(|(k, _, inside)| (k, inside)), Some((closed, vec![closed])));
        forget_aux(&[closed]);
        assert_eq!(set_aside_closed().map(|(k, ..)| k), None);
        assert!(is_standing(waits) && !is_standing(closed));
        forget_aux(&[7, waits]);
    }

    /// A stored row's answer is given, and a frame set aside meanwhile reads
    /// part of the row through another unknown: that part stays, and what
    /// nothing reads is gone. So does what its answer reads.
    #[test]
    fn a_name_a_frame_set_aside_reads_outlives_its_row() {
        let _scope = Scope::enter();
        let part = |of: InferredType| {
            let t = mint_aux(of, AuxOp::Opened { by: [(vec![crate::model::file_analysis::WriteKey::Unknown], false)].into_iter().collect() });
            (t.passes_named()[0], t)
        };
        let (read, a) = part(InferredType::ClassName("A".into()));
        let (between, over) = part(a);
        let (unread, _) = part(InferredType::ClassName("B".into()));
        defer_frame(7, over.clone());
        forget_unread(&[read, unread], &[]);
        assert_eq!([read, between, unread].map(is_live), [true, true, false]);
        forget_aux(&[7]);
        forget_unread(&[read, between], &over.passes_named());
        assert_eq!([read, between].map(is_live), [true, true]);
        forget_unread(&[read, between], &[]);
        assert_eq!([read, between].map(is_live), [false, false]);
    }

    /// A frame open above is part of the system: it can add to it still.
    #[test]
    fn a_system_under_an_open_frame_does_not_stand() {
        let _scope = Scope::enter();
        frame_opens(3);
        let body = ty(json!({ "Union": ["String", hold(3)] }));
        defer_frame(7, body.clone());
        assert!(!stand(7, &body));
        frame_closes(3);
        forget_aux(&[7]);
    }

    /// A call nobody has dispatched is left to the frames still open, whichever
    /// of them asked it. Once none is, its system is given up.
    #[test]
    fn a_call_nobody_dispatched_waits_for_every_open_frame() {
        let _scope = Scope::enter();
        frame_opens(3);
        frame_opens(4);
        defer_frame(7, send_on(InferredType::ClassName("A".into()), vec![]));
        waits_for(7, 4);
        frame_closes(4);
        assert_eq!(set_aside_closed().map(|(k, ..)| k), None);
        frame_closes(3);
        assert_eq!(set_aside_closed().map(|(k, ..)| k), Some(7));
        forget_aux(&[7]);
    }

    /// A loop on itself alone waits for no name another supplies: it is closed
    /// here once its questions are answered.
    #[test]
    fn a_system_nothing_outside_holds_open_does_not_stand() {
        let _scope = Scope::enter();
        let body = ty(json!({ "Union": ["String", hold(7)] }));
        defer_frame(7, body.clone());
        assert!(!stand(7, &body));
        forget_aux(&[7]);
    }

    /// What reads a system that stands waits as long as that one does: its
    /// calls are for the reader that binds the free name.
    #[test]
    fn a_reader_of_a_system_that_stands_waits_with_it() {
        let _scope = Scope::enter();
        let body = free(0);
        defer_frame(7, body.clone());
        assert!(stand(7, &body));
        let reads = |t: InferredType| reached_until(&t, &HashSet::default(), &waited_for_by(8)).is_none();
        assert!(reads(ty(json!({ "Union": ["Numeric", hold(7)] }))));
        assert!(!reads(ty(json!({ "Union": ["Numeric", hold(8)] }))));
        forget_aux(&[7]);
    }

    #[test]
    fn a_hold_of_a_frame_outside_the_system_is_refused() {
        let t = ty(json!({ "Union": ["String", hold(3)] }));
        assert_eq!(solve_frames(&[Equation { name: 7, term: EqTerm::Body(&t) }], &crate::model::file_analysis::Unordered).err(), Some(Unspelled::Foreign(3)));
    }

    fn call(args: Vec<InferredType>, cases: Vec<(Receiver, Option<InferredType>)>) -> AuxOp {
        AuxOp::Send(Box::new(SendCall {
            site: tree_sitter::Point::default(),
            callee: crate::model::witnesses::Callee::Method { name: "m".into(), lookup: crate::model::witnesses::Lookup::Receiver, constructs: false, beside: false },
            passes: crate::model::witnesses::ArgCount::Exactly(args.len() as u32),
            args: crate::model::witnesses::reducers::PassedArgs::new(args),
            demand: crate::model::witnesses::reducers::Handed::NONE,
            home: SendHome::Index,
            cases,
        }))
    }

    fn send_on(base: InferredType, args: Vec<InferredType>) -> InferredType {
        mint_aux(base, call(args, Vec::new()))
    }

    fn classes(r: &Receivers) -> Vec<String> {
        r.keys().map(|k| k.text().to_string()).collect()
    }

    fn pass_of(t: &InferredType) -> u32 {
        match t {
            InferredType::Pending { pass } => *pass,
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
        let none = |_| None;
        let mut on = Dispatched::following();
        assert_eq!(classes(&on.of(pass_of(&a), &InHand { frame: None, filling: &none }).1), vec!["Calc"]);
        assert_eq!(classes(&on.of(pass_of(&b), &InHand { frame: None, filling: &none }).1), vec!["BigFloat"]);
        // A receiver read through an operation and through the frame being
        // solved (`$x = $x->m` round a loop) is reached through their terms;
        // a case filled so far adds what it answers.
        let frame = 7;
        let body = ty(json!({ "Union": [{ "ClassName": "Loop" }, hold(frame)] }));
        let c = send_on(InferredType::pending(frame), vec![]);
        assert_eq!(classes(&on.of(pass_of(&c), &InHand { frame: Some((frame, &body)), filling: &none }).1), vec!["Loop"]);
        // `$x->m->n`: `n`'s receiver is what `m` answers, not `m`'s receiver.
        let d = send_on(c.clone(), vec![]);
        assert!(classes(&on.of(pass_of(&d), &InHand { frame: Some((frame, &body)), filling: &none }).1).is_empty());
        let answer = InferredType::ClassName("Answer".into());
        on.gains(pass_of(&c), answer.clone());
        let filling = |k: u32| (k == pass_of(&c)).then(|| vec![&answer]);
        assert_eq!(classes(&on.of(pass_of(&d), &InHand { frame: Some((frame, &body)), filling: &filling }).1), vec!["Answer"]);
        forget_aux(&[pass_of(&a), pass_of(&b), pass_of(&c), pass_of(&d)]);
    }

    /// The class a constructor was called on asks no case where the same class
    /// stated is asked one, whichever of the two is met first: that case is
    /// read for both. Met first, it had its own already.
    #[test]
    fn a_class_supposed_is_asked_only_where_it_is_not_stated() {
        let _scope = Scope::enter();
        let exactly = crate::model::file_analysis::ObjectOf::exactly("Kid");
        let supposed = InferredType::ClassName(crate::model::file_analysis::ObjectOf { supposed: true, ..exactly.clone() });
        let stated = InferredType::ClassName(exactly);
        let made = send_on(InferredType::ClassName("Lib".into()), vec![]);
        let read = send_on(made.clone(), vec![]);
        let asked = |answers: &[&InferredType]| {
            let mut on = Dispatched::following();
            let filling = |k: u32| (k == pass_of(&made)).then(|| answers.to_vec());
            let hand = InHand { frame: None, filling: &filling };
            let out = on.of(pass_of(&read), &hand).1;
            out.keys().filter_map(|r| match r { Receiver::Class(o) => Some((o.class.clone(), o.supposed)), _ => None }).collect::<Vec<_>>()
        };
        assert_eq!(asked(&[&supposed]), vec![("Kid".to_string(), true)]);
        assert_eq!(asked(&[&supposed, &stated]), vec![("Kid".to_string(), false)]);
        assert_eq!(asked(&[&stated, &supposed]), vec![("Kid".to_string(), false)]);
        forget_aux(&[pass_of(&made), pass_of(&read)]);
    }

    /// A call whose receiver was both, and is the supposed class alone by now,
    /// still has its case: the stated one's.
    #[test]
    fn the_case_of_a_class_stated_answers_the_same_one_supposed() {
        let _scope = Scope::enter();
        let kid = crate::model::file_analysis::ObjectOf::exactly("Kid");
        let (stated, supposed) = (Receiver::Class(kid.clone()), InferredType::ClassName(kid.told_otherwise()));
        let has_all = |case: Receiver, on: InferredType| {
            let sent = pass_of(&mint_aux(on, call(vec![], vec![(case, None)])));
            let all = sends_filled(&[sent]);
            forget_aux(&[sent]);
            all
        };
        assert!(has_all(stated, supposed));
        assert!(!has_all(Receiver::Class(kid.told_otherwise()), InferredType::ClassName(kid)));
    }

    /// `$x` handed down a chain of a hundred subs, and the first of them
    /// written again. Where it still gives the class, though it reads one
    /// unknown less, no other sub is looked at. Where it gives another class,
    /// a call met later runs on that one alone.
    #[test]
    fn an_equation_written_again_is_followed_only_where_it_gives_less() {
        let _scope = Scope::enter();
        let _query = crate::util::query_budget::enter();
        let class = |c: &str| ty(json!({ "ClassName": c }));
        let none = InHand { frame: None, filling: &|_| None };
        defer_frame(200, class("A"));
        defer_frame(1, ty(json!({ "Union": [{ "ClassName": "A" }, hold(200)] })));
        (2..=100).for_each(|k| defer_frame(k, ty(json!({ "Union": ["Undef", hold(k - 1)] }))));
        let last = |arg: &str| pass_of(&send_on(InferredType::pending(100), vec![class(arg)]));
        let (first, second, third) = (last("1"), last("2"), last("3"));
        let mut on = Dispatched::following();
        assert_eq!(classes(&on.of(first, &none).1), ["A"]);

        defer_frame(1, class("A"));
        let before = crate::util::query_budget::used().work;
        assert_eq!(classes(&on.of(second, &none).1), ["A"]);
        let spent = crate::util::query_budget::used().work - before;
        assert!(spent <= 10, "{spent} steps to see that nothing changed");

        defer_frame(1, class("B"));
        assert_eq!(classes(&on.of(third, &none).1), ["B"]);
        forget_aux(&(1..=100).chain([200, first, second, third]).collect::<Vec<u32>>());
    }

    /// A class put before a list still being solved: what is at the front, and
    /// what a shift leaves, are read without the rest. Where two lists may
    /// stand there, whose classes only the asker's order joins, the read waits.
    #[test]
    fn the_front_of_a_list_is_read_whatever_follows_it() {
        use crate::model::file_analysis::{ListForm, WriteKey};
        use crate::model::witnesses::ProjectionStep;
        let _scope = Scope::enter();
        let class = |c: &str| InferredType::ClassName(c.into());
        let rest = InferredType::pending(7);
        let after = |c: &str| {
            let added = InferredType::tuple_of(vec![class(c)], None, ListForm::Values);
            mint_aux(rest.clone(), AuxOp::Extend { hops: vec![WriteKey::Prepend], value: Some(added), how: Lands::default() })
        };
        let first = || AuxOp::Project(ProjectionStep::ArrayIndex(0));
        let shift = || AuxOp::Extend { hops: vec![WriteKey::Shift], value: None, how: Lands::default() };
        assert_eq!(mint_aux(after("A"), first()), class("A"));
        assert_eq!(mint_aux(after("A"), shift()), rest);
        let either = crate::model::file_analysis::join_all(&[after("A"), after("B")], &crate::model::file_analysis::Unordered).unwrap();
        let waits = mint_aux(either, first());
        assert!(waits.is_pending(), "{waits:?}");
        forget_aux(&[pass_of(&after("A")), pass_of(&after("B")), pass_of(&waits)]);
    }

    /// `set_aside_closed` by its definition, over every unknown set aside.
    fn closed_by_definition() -> Option<(u32, Vec<u32>)> {
        let mut keys: Vec<u32> = DEFERRED.with(|d| d.borrow().map.keys().copied().collect());
        REREAD.with(|r| keys.extend(r.borrow().iter().filter(|k| is_live(**k))));
        keys.sort_unstable();
        let mut held = HashSet::default();
        let mut rows: Vec<u32> = READING.with(|r| r.borrow().terms.iter().flatten().copied().collect());
        while let Some(k) = rows.pop() {
            if is_live(k) && held.insert(k) {
                with_names(k, |ns| rows.extend_from_slice(ns));
            }
        }
        keys.into_iter().find_map(|k| {
            let (mut reached, mut stack) = (HashSet::default(), vec![k]);
            while let Some(n) = stack.pop() {
                if held.contains(&n) || !is_live(n) && !is_aux(n) {
                    return None;
                }
                if reached.insert(n) {
                    with_names(n, |ns| stack.extend(ns.iter().copied().filter(|m| *m != n)));
                }
            }
            Some((k, reached_from(k)))
        })
    }

    /// A close reads its name in every equation there is; one written later
    /// that names it is noted, once, whatever kind of name it is, and one
    /// naming only live names is not.
    #[test]
    fn an_equation_written_after_a_close_is_noted() {
        let _query = crate::util::query_budget::enter();
        let _scope = Scope::enter();
        let inner = send_on(InferredType::pending(7), Vec::new());
        forget_aux(&[pass_of(&inner)]);
        let close = |ts: &[&InferredType]| ts.iter().map(|_| InferredType::String).collect();
        close_live(&[(pass_of(&inner), Some(InferredType::String)), (7, Some(InferredType::String))], &close);
        assert_eq!(take_late_closed(), Vec::<u32>::new());
        let outer = send_on(inner.clone(), Vec::new());
        let frame = send_on(InferredType::pending(7), Vec::new());
        let live = send_on(outer.clone(), Vec::new());
        assert_eq!(take_late_closed(), vec![7, pass_of(&inner)]);
        assert_eq!(take_late_closed(), Vec::<u32>::new());
        forget_aux(&[pass_of(&outer), pass_of(&frame), pass_of(&live)]);
    }

    /// Looking only at what was written since the last look finds the system
    /// a look at every unknown finds, whatever order frames are set aside,
    /// operations are minted, names close, and stored rows are read, step
    /// and are done in.
    #[test]
    fn fuzz_a_look_at_what_was_written_finds_what_a_look_at_everything_does() {
        let found: usize = (1..400).map(|seed| a_random_run(seed).0).sum();
        assert!(found > 400, "{found}");
    }

    /// What the looks charge is the same every time: a question near its
    /// limit is cut in every run or in none.
    #[test]
    fn fuzz_the_looks_of_one_run_charge_the_same_every_time() {
        for seed in 1..200 {
            assert_eq!(a_random_run(seed).1, a_random_run(seed).1, "seed {seed}");
        }
    }

    /// One fixed run of what the sweeps above vary: a system a row holds is
    /// not found until the row lets go, one that waits on a frame still open
    /// above is found once that frame closes, and a call holding two frames
    /// is found after them, on its own: a value never waits on what holds
    /// it. A look charges the same each time.
    #[test]
    fn a_look_finds_each_system_once_nothing_outside_holds_it() {
        let run = || {
            let _query = crate::util::query_budget::enter();
            let _scope = Scope::enter();
            let body = |k: u32, other: u32| ty(json!({ "Union": ["Numeric", hold(k), hold(other)] }));
            let close = |names: &[u32]| {
                let passes: Vec<(u32, Option<InferredType>)> = names.iter().map(|n| (*n, Some(InferredType::String))).collect();
                close_live(&passes, &|ts| ts.iter().map(|_| InferredType::String).collect());
                forget_aux(names);
            };
            let mut seen = Vec::new();
            let look = |seen: &mut Vec<Option<(u32, Vec<u32>)>>| seen.push(set_aside_closed().map(|(k, _, inside)| (k, inside)));
            // 1 and 2 hold each other, and a row being read holds 2.
            let row = RowReading::enter();
            row.holds(vec![2]);
            defer_frame(1, body(1, 2));
            defer_frame(2, body(2, 1));
            look(&mut seen);
            drop(row);
            look(&mut seen);
            close(&[1, 2]);
            // 3 waits on 4, a frame still open above.
            defer_frame(3, body(3, 4));
            look(&mut seen);
            close(&[4]);
            look(&mut seen);
            close(&[3]);
            // A call on 5 answering 6, minted before 5 and 6 are set aside:
            // it holds them, they do not hold it.
            let aux = pass_of(&mint_aux(InferredType::pending(5), call(vec![], vec![(Receiver::Class("C".into()), Some(InferredType::pending(6)))])));
            defer_frame(5, body(5, 6));
            defer_frame(6, body(6, 5));
            look(&mut seen);
            close(&[5, 6]);
            look(&mut seen);
            close(&[aux]);
            (aux, seen, crate::util::query_budget::used().work)
        };
        let (aux, seen, work) = run();
        assert_eq!(seen, vec![None, Some((1, vec![2])), None, Some((3, vec![])), Some((5, vec![6])), Some((aux, vec![aux]))]);
        assert_eq!(work, 39, "charged");
        assert_eq!(run().2, work, "a second run charges the same");
    }

    /// Frame 2 is set aside holding frame 3, still running, and 1 holds 2.
    /// A look goes from what was written to what holds it and stops, so a
    /// look after nothing was written is free, and one after 3 is set aside
    /// too finds all three closed, the first of them the one furthest off.
    #[test]
    fn a_look_goes_only_from_what_was_written() {
        let _query = crate::util::query_budget::enter();
        let _scope = Scope::enter();
        let look = || {
            let before = crate::util::query_budget::used().work;
            let found = set_aside_closed().map(|(k, _, inside)| (k, inside));
            (found, crate::util::query_budget::used().work - before)
        };
        defer_frame(2, ty(json!({ "Union": ["Numeric", hold(3)] })));
        defer_frame(1, ty(json!({ "Union": ["String", hold(2)] })));
        assert_eq!(look(), (None, 4));
        assert_eq!(look(), (None, 0));
        defer_frame(3, ty(json!({ "Union": ["Numeric", hold(1)] })));
        assert_eq!(look().0, Some((1, vec![2, 3])));
        forget_aux(&[1, 2, 3]);
    }

    /// Frame 1 reads frame 2, which takes in a wider body under another
    /// spelling: the solve they were brought to goes on from there. Set aside
    /// anew it is another equation, and that solve is of no use.
    #[test]
    fn a_solve_goes_on_past_a_wider_frame() {
        let _query = crate::util::query_budget::enter();
        let _scope = Scope::enter();
        let order = &crate::model::file_analysis::Unordered;
        let (body, two) = (ty(hold(2)), [ty(hold(2))]);
        let mut open = OpenSolve::new(order);
        let mut told = |written: &[u32]| match open.go_on(&two, written, (1, &body), Untyped::Anything) {
            Ok(ReadOpen::Values(values)) => Some(values),
            Ok(ReadOpen::Another) => None,
            Err(_) => panic!("a system of two frames is solved"),
        };
        defer_frame(3, InferredType::String);
        defer_frame(2, ty(json!({ "Union": ["Numeric", hold(1)] })));
        assert_eq!(told(&[]), Some(vec![(2, Some(InferredType::Numeric))]));
        widen_frame(2, ty(json!({ "Union": [hold(1), hold(3), "Numeric"] })));
        assert_eq!(told(&[2]), Some(vec![(2, Some(ty(json!({ "Union": ["Numeric", "String"] }))))]));
        defer_frame(4, ty(json!({ "Union": ["String", "Numeric", "HashRef"] })));
        widen_frame(2, ty(hold(4)));
        assert_eq!(told(&[2]), Some(vec![(2, Some(ty(json!({ "Union": ["HashRef", "Numeric", "String"] }))))]));
        defer_frame(2, InferredType::Numeric);
        assert_eq!(told(&[2]), None);
        forget_aux(&[2, 3, 4]);
    }

    /// `{ k => X }` settled on an object of `B`, where `X` was a string and
    /// then may be the caller's own object too: the solve goes on, and puts
    /// the object there.
    #[test]
    fn a_solve_goes_on_past_its_first_invocant() {
        let _query = crate::util::query_budget::enter();
        let _scope = Scope::enter();
        let order = &crate::model::file_analysis::Unordered;
        let object = InferredType::ClassName(crate::model::file_analysis::ObjectOf::exactly("B"));
        let own = InferredType::FirstParam { package: "A".into() };
        let of = |k: serde_json::Value| ty(json!({ "HashWithKeys": { "form": 1, "keys": { "Def": [["k", k]] }, "rest": null } }));
        defer_frame(3, InferredType::String);
        defer_frame(4, of(hold(3)));
        let settled = mint_aux(ty(hold(4)), AuxOp::Settled(Box::new(SettledOn { own: "A".into(), object: object.clone(), args: vec![] })));
        let name = settled.passes_named()[0];
        let body = ty(hold(2));
        let mut open = OpenSolve::new(order);
        let two = [settled];
        let told = |open: &mut OpenSolve, written: &[u32]| match open.go_on(&two, written, (1, &body), Untyped::Anything) {
            Ok(ReadOpen::Values(values)) => values.into_iter().find(|(n, _)| *n == name).and_then(|(_, v)| v),
            Ok(ReadOpen::Another) => None,
            Err(_) => panic!("the system is solved"),
        };
        let with = |v: InferredType| Some(ty(json!({ "HashWithKeys": { "form": 1, "keys": { "Def": [["k", serde_json::to_value(crate::model::file_analysis::join(&InferredType::String, &v, order)).unwrap()]] }, "rest": null } })));
        assert_eq!(told(&mut open, &[]), with(InferredType::String));
        widen_frame(3, crate::model::file_analysis::join(&InferredType::String, &own, order));
        assert_eq!(told(&mut open, &[3]), with(object));
        forget_aux(&[3, 4, name]);
    }

    /// Systems found, and the work charged for finding them.
    fn a_random_run(seed: u64) -> (usize, u64) {
        let _query = crate::util::query_budget::enter();
        let mut found = 0;
        {
            let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut roll = |n: u64| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x % n
            };
            let _scope = Scope::enter();
            let string = InferredType::String;
            let close = |names: &[u32]| {
                let passes: Vec<(u32, Option<InferredType>)> = names.iter().map(|n| (*n, Some(string.clone()))).collect();
                close_live(&passes, &|ts| ts.iter().map(|t| crate::model::file_analysis::close_passes(&passes, &[*t], &Default::default(), &crate::model::file_analysis::Unordered).pop().flatten().unwrap_or(string.clone())).collect());
                forget_aux(names);
            };
            let mut settle = |names: &mut Vec<u32>| loop {
                let want = closed_by_definition();
                let got = set_aside_closed().map(|(k, _, inside)| (k, inside));
                assert_eq!(got, want, "seed {seed}");
                let Some((k, mut system)) = got else { break };
                found += 1;
                system.push(k);
                close(&system);
                names.retain(|n| !system.contains(n));
            };
            let mut open: Vec<u32> = (1..=8).collect();
            let mut names = open.clone();
            let mut rows: Vec<RowReading> = Vec::new();
            while !open.is_empty() && !names.is_empty() {
                let at = names[roll(names.len() as u64) as usize];
                match roll(7) {
                    4 => rows.push(RowReading::enter()),
                    5 => rows.iter().for_each(|r| r.holds(vec![names[roll(names.len() as u64) as usize]])),
                    6 => drop(rows.pop()),
                    0 | 1 => {
                        let arm = InferredType::pending(names[roll(names.len() as u64) as usize]);
                        names.push(pass_of(&mint_aux(InferredType::pending(at), call(vec![], vec![(Receiver::Class("C".into()), Some(arm))]))));
                    }
                    2 => {
                        let k = open.swap_remove(roll(open.len() as u64) as usize);
                        defer_frame(k, ty(json!({ "Union": ["Numeric", hold(at), hold(k)] })));
                    }
                    _ => {
                        let k = open.swap_remove(roll(open.len() as u64) as usize);
                        close(&[k]);
                        names.retain(|n| *n != k);
                    }
                }
                settle(&mut names);
            }
            while let Some(row) = rows.pop() {
                drop(row);
                settle(&mut names);
            }
            assert!(DEFERRED.with(|d| d.borrow().is_empty()), "seed {seed}: a frame is left set aside");
            let left: Vec<u32> = AUX.with(|a| a.borrow().map.keys().copied().collect());
            forget_aux(&left);
        }
        (found, crate::util::query_budget::used().work)
    }

    /// `f($a, $b)` where each argument is a finished loop: the call holds
    /// both, and neither waits on the other.
    #[test]
    fn two_closed_systems_with_one_holder_each_close() {
        let _scope = Scope::enter();
        let body = |k: u32, other: u32| ty(json!({ "Union": ["Numeric", hold(k), hold(other)] }));
        let holder = pass_of(&mint_aux(InferredType::pending(1), call(vec![], vec![(Receiver::Class("C".into()), Some(InferredType::pending(3)))])));
        defer_frame(1, body(1, 2));
        defer_frame(3, body(3, 4));
        defer_frame(2, body(2, 1));
        defer_frame(4, body(4, 3));
        let (k, _, inside) = set_aside_closed().expect("a closed system");
        assert_eq!((k, inside), (1, vec![2]));
        forget_aux(&[1, 2]);
        let (k, _, inside) = set_aside_closed().expect("the other one");
        assert_eq!((k, inside), (3, vec![4]));
        forget_aux(&[3, 4, holder]);
    }

    #[test]
    fn two_frames_holding_each_other_solve_jointly() {
        let a = ty(json!({ "Union": ["Numeric", hold(2)] }));
        let b = ty(json!({ "Union": ["String", hold(1)] }));
        let out = solve_frames(&[Equation { name: 1, term: EqTerm::Body(&a) }, Equation { name: 2, term: EqTerm::Body(&b) }], &crate::model::file_analysis::Unordered).expect("spelled");
        assert_eq!(out[0].1, out[1].1, "{out:?}");
    }

    /// A system kept for one asker says nothing of what another calls its
    /// unknowns: the second is told its own names.
    #[test]
    fn a_kept_answer_is_named_by_who_asks() {
        use crate::model::file_analysis::RecName;
        let node = ty(json!({ "HashWithKeys": { "form": 0, "keys": { "Def": [["next", hold(1)]] }, "rest": null } }));
        let number = InferredType::Numeric;
        let eqs: Vec<Equation> = (1..=20).map(|name| Equation { name, term: EqTerm::Body(if name == 1 { &node } else { &number }) }).collect();
        let named_for = |variable: &str| {
            let names = |x: u32| GoesBy::by((x == 1).then(|| DefName::new(RecName::Variable(variable.into()), None)));
            let out = solve_frames_named(&eqs, &crate::model::file_analysis::Unordered, Untyped::Anything, &names).expect("spelled");
            serde_json::to_string(&out[0].1).unwrap()
        };
        let _query = crate::util::query_budget::enter();
        for variable in ["$node", "$link"] {
            let told = named_for(variable);
            assert!(told.contains(&format!(r#"{{"Variable":"{variable}"}}"#)), "{told}");
        }
    }

    /// A recursion that comes into a system with a name comes out with it,
    /// whether it is closed or a shape of it holds an unknown; and what the
    /// system answered for one name is not told of another.
    #[test]
    fn a_recursion_a_system_holds_keeps_its_name() {
        let _query = crate::util::query_budget::enter();
        for holds in [json!("Numeric"), hold(2)] {
            for variable in ["$node", "$link"] {
                let shape = json!({ "HashWithKeys": { "form": 0, "keys": { "Def": [["next", { "RecVar": 0 }], ["of", holds]] }, "rest": null } });
                let named = json!({ "Def": [{ "name": { "Variable": variable }, "site": null }] });
                let list = ty(json!({ "Sequence": { "form": 0, "rest": null, "slots": { "Def": [{ "Rec": { "defs": { "Def": [shape] }, "root": 0, "names": named } }] } } }));
                let number = InferredType::Numeric;
                let eqs: Vec<Equation> = (1..=20).map(|name| Equation { name, term: EqTerm::Body(if name == 1 { &list } else { &number }) }).collect();
                let out = solve_frames(&eqs, &crate::model::file_analysis::Unordered).expect("spelled");
                let told = serde_json::to_string(&out[0].1).unwrap();
                assert!(told.contains(&format!(r#"{{"Variable":"{variable}"}}"#)), "holding {holds}: {told}");
            }
        }
    }

    /// What reads a recursion never names it: `$was` takes `$tree`'s value on
    /// each pass of a loop that keeps its own, and both answers go by `$tree`
    /// as they do where `$tree` was closed before `$was` was asked.
    #[test]
    fn a_reader_of_a_recursion_does_not_name_it() {
        use crate::model::file_analysis::RecName;
        let _query = crate::util::query_budget::enter();
        let tree = ty(json!({ "Sequence": { "form": 0, "rest": null, "slots": { "Def": [hold(1)] } } }));
        let was = ty(json!({ "Union": [hold(1), hold(2)] }));
        let eqs = [Equation { name: 1, term: EqTerm::Body(&tree) }, Equation { name: 2, term: EqTerm::Body(&was) }];
        let names = |x: u32| GoesBy::by(Some(DefName::new(RecName::Variable(if x == 1 { "$tree" } else { "$was" }.into()), None)));
        let out = solve_frames_named(&eqs, &crate::model::file_analysis::Unordered, Untyped::Anything, &names).expect("spelled");
        for (name, answer) in &out {
            let told = serde_json::to_string(answer).unwrap();
            assert!(told.contains(r#"{"Variable":"$tree"}"#), "{name}: {told}");
        }
    }

    /// `$tree = [ $x ? 'leaf' : $tree ]`: the shape that comes round is what
    /// the list holds, a string or such a list, and no unknown is just that.
    /// It goes by `$tree`, which builds it, and not by `@stack`, a list of
    /// another form the same cycle runs through.
    #[test]
    fn a_shape_no_unknown_is_goes_by_what_builds_it() {
        use crate::model::file_analysis::RecName;
        let _query = crate::util::query_budget::enter();
        let list = |form: u32, slot: serde_json::Value| ty(json!({ "Sequence": { "form": form, "rest": null, "slots": { "Def": [slot] } } }));
        let (tree, stack) = (list(0, json!({ "Union": ["String", hold(1), hold(2)] })), list(1, hold(1)));
        let eqs = [Equation { name: 1, term: EqTerm::Body(&tree) }, Equation { name: 2, term: EqTerm::Body(&stack) }];
        let names = |x: u32| GoesBy::by(Some(DefName::new(RecName::Variable(if x == 1 { "$tree" } else { "@stack" }.into()), None)));
        let out = solve_frames_named(&eqs, &crate::model::file_analysis::Unordered, Untyped::Anything, &names).expect("spelled");
        let told = serde_json::to_string(&out[0].1).unwrap();
        assert!(told.contains(r#"{"Variable":"$tree"}"#), "{told}");
        assert!(!told.contains("@stack"), "{told}");
    }

    /// `while ($node = shift @stack) { $is = $node->[$i]; $node->[$i] = $is }`:
    /// both build the list they pass on, and it goes by `$node`, which is
    /// filled first, however many unknowns are `$is`.
    #[test]
    fn a_recursion_goes_by_the_variable_filled_first() {
        use crate::model::file_analysis::RecName;
        let _query = crate::util::query_budget::enter();
        let list = |slot: serde_json::Value| ty(json!({ "Sequence": { "form": 0, "rest": null, "slots": { "Def": [slot] } } }));
        let (node, is) = (list(json!({ "Union": ["String", hold(3)] })), ty(json!({ "Union": [hold(1), hold(2)] })));
        let eqs = [
            Equation { name: 1, term: EqTerm::Body(&node) },
            Equation { name: 2, term: EqTerm::Body(&is) },
            Equation { name: 3, term: EqTerm::Body(&is) },
        ];
        let filled = |row| Some(crate::model::file_analysis::Span { start: tree_sitter::Point::new(row, 0), end: tree_sitter::Point::new(row, 1) });
        let names = |x: u32| {
            let (name, row) = if x == 1 { ("$node", 1) } else { ("$is", 2) };
            GoesBy::by(Some(DefName { filled: filled(row), ..DefName::new(RecName::Variable(name.into()), None) }))
        };
        let out = solve_frames_named(&eqs, &crate::model::file_analysis::Unordered, Untyped::Anything, &names).expect("spelled");
        let told = serde_json::to_string(&out[0].1).unwrap();
        assert!(told.contains(r#"{"Variable":"$node"}"#), "{told}");
        assert!(!told.contains("$is"), "{told}");
    }

    /// The room an answer has goes by what the system says, written out: a
    /// list held twice is as much to print as two alike.
    #[test]
    fn a_shared_list_is_room_wherever_it_stands() {
        let list = r#"{"Sequence":{"form":0,"rest":null,"slots":DEF}}"#;
        let (def, back) = (list.replace("DEF", r#"{"Def":["Numeric","String"]}"#), list.replace("DEF", r#"{"Ref":0}"#));
        let printed = |second: &str| {
            let t: InferredType = serde_json::from_str(&format!(r#"{{"HashWithKeys":{{"form":0,"keys":{{"Def":[["a",{def}],["b",{second}]]}},"rest":null}}}}"#)).unwrap();
            SysKey::of(&[Equation { name: 1, term: EqTerm::Body(&t) }], LangRules::PERL).ok().expect("spelled").printed()
        };
        assert_eq!((printed(&back), printed(&def)), (7, 7));
    }
}
