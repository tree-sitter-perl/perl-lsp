//! Calls that pass a value still being solved, asked for what it comes to.
//!
//! A call is dispatched on what its receiver is, one case for each. What it
//! passes goes along by name as long as it is unsolved, and in a circle of
//! methods that hand an argument on, each way round is another name for one
//! value: the work follows the ways through the circle, not its methods. So
//! such a call met `STEPS_BY_NAME` calls down from one asked by value is held
//! back. Once nothing else of the system can be filled, the system is solved
//! with the cases in hand, each call held back is asked for the values its
//! arguments have there, and the system solved again, until no call is asked
//! anything new.
//!
//! The answer is the one walking every way gives, in whatever order the calls
//! are asked (`docs/adr/stored-equations.md` §Calls asked by value).

use super::super::solver::engine as eng;
use super::*;
use crate::solver::value::nested;

/// How many calls down a chain of calls asked by name one that passes a value
/// still being solved is held back. Held back at the first, a file whose
/// methods lean on each other is left as one system none of whose parts
/// closes (Math::BigInt: 41,000 unknowns for 10,000); at the third, the ways
/// round a circle multiply again.
pub(super) const STEPS_BY_NAME: usize = 2;

/// How many containers down an argument is told whole. Past that its places
/// are told by the last step to them (`nested::folded`), or a sub that hands
/// itself its argument in one more hash is never done
/// (`Net::Ping->new({host => $host})`).
const MOST_NESTED: usize = 3;

/// How often a call's answer gives way to the one for a wider argument. After
/// that the answers are joined: one that goes back and forth would never
/// settle.
const MOST_REPLACED: usize = 8;

/// A callee asked on a receiver for some values.
pub(super) type Question = (Callee, eng::Receiver, Handed, ArgCount, PassedArgs);

/// What each question answered, by what the call gives where no method of
/// the receiver does (`SendCall::otherwise`), which two operators that ask
/// one question need not share.
type Answers = QueryMap<(Question, Option<InferredType>), Option<InferredType>>;

/// The calls one fill holds back, each on one receiver.
#[derive(Default)]
pub(super) struct HeldBack {
    calls: Vec<Held>,
    met: QuerySet<(u32, eng::Receiver)>,
    answers: Answers,
    typed: eng::TypedLazies,
    /// Some right side can't be typed here, and stands for anything.
    untyped: bool,
    /// Calls that go by name after all: what they pass is none of the
    /// system's to solve.
    by_name: QuerySet<(u32, eng::Receiver)>,
    /// The system can't be solved, so every call goes by name.
    unsolvable: bool,
    /// What the unknowns come to that the arguments read so far reach, each
    /// as last solved.
    values: Values,
    /// The calls whose arguments were read, and what was written since: only
    /// what reads that is read again. Each time the whole system would be
    /// solved for a few arguments (bigint.pm: 14,000 unknowns, eight times).
    read: QuerySet<u32>,
    written: Option<eng::Changes>,
}

#[derive(Clone)]
struct Held {
    send: u32,
    on: eng::Receiver,
    receiver: InferredType,
}

impl HeldBack {
    /// Whether the call `op`, `send`, on `on` is held back for what it
    /// passes: where it was `met_by_name`, its own name would be one for each
    /// way to it.
    /// An operator's overload always is: a file writes one operator in many
    /// places and few types reach them, so by value they share a few
    /// questions where by name each place walks the overload's body.
    pub(super) fn waits_for_value(&self, send: u32, op: &eng::AuxOp, on: &eng::Receiver, met_by_name: bool) -> bool {
        let eng::AuxOp::Send(call) = op else { return false };
        !self.unsolvable
            && call.passes_unsolved()
            && !self.by_name.contains(&(send, on.clone()))
            && (met_by_name || call.otherwise.is_some() || self.met.contains(&(send, on.clone())))
    }

    pub(super) fn take(&mut self, send: u32, on: eng::Receiver, receiver: InferredType) {
        if self.met.insert((send, on.clone())) {
            self.read.remove(&send);
            self.calls.push(Held { send, on, receiver });
        }
    }
}

/// What came of asking the calls held back.
pub(super) enum Asked {
    /// The system may have grown.
    More,
    /// Every call has the answer for what it passes.
    Nothing,
    /// The system waits for another's name.
    Elsewhere,
}

/// How an argument the system gives no value is read. Each is tried once
/// nothing is left to ask by the one before.
#[derive(Clone, Copy, PartialEq)]
enum Without {
    /// It may get one yet.
    Waits,
    /// It never will (`sub f { f($x) }`): the least value.
    IsNever,
}

type Values = QueryMap<u32, Option<InferredType>>;

/// A call held back, and what it is to be asked now.
struct Ask {
    held: Held,
    call: eng::SendCall,
    question: Question,
}

impl QueryState {
    /// Ask each call `held` back for the values its arguments have as the
    /// cases in hand stand.
    pub(super) fn ask_by_value(&mut self, reg: &ReducerRegistry, bag: &WitnessBag, q: &ReducerQuery, name: u32, body: &mut InferredType, filling: &mut Filling, held: &mut HeldBack, waited_for: &dyn Fn(u32) -> bool) -> Result<Asked, SendGap> {
        if held.calls.is_empty() || held.unsolvable {
            return Ok(Asked::Nothing);
        }
        crate::util::ghost_stats::count("by_value.rounds");
        self.file_cases(filling, true, q);
        // A question no index has answered reads as anything here, and no
        // call is asked with that.
        if q.context.is_some_and(|c| c.index.holds_exits()) && eng::left_to_its_reader(name, body) {
            return Ok(Asked::Elsewhere);
        }
        let untyped = if held.untyped { eng::Untyped::Anything } else { eng::Untyped::Refused };
        let Some(system) = eng::whole_system(name, body) else {
            held.unsolvable = true;
            filling.fill.holds_none();
            return Ok(Asked::More);
        };
        let written = held.written.get_or_insert_with(eng::Changes::from_now).take();
        let changed = eng::readers_of(&written, &system);
        let mut now: QuerySet<u32> = Default::default();
        let mut passed: Vec<InferredType> = Vec::new();
        for send in held.calls.iter().map(|h| h.send).filter(|n| system.contains(n)) {
            let Some(eng::AuxOp::Send(call)) = eng::aux_of(send).map(|a| a.op) else { continue };
            let moved = |t: &InferredType| t.passes_named().iter().any(|n| *n == name || changed.contains(n));
            if (!held.read.contains(&send) || call.args.iter().any(moved)) && now.insert(send) {
                passed.extend(call.args.iter().cloned());
            }
        }
        match eng::solve_reached(&passed, name, body, class_order(q), untyped) {
            Ok(solved) => {
                held.values.extend(solved);
                held.read.extend(&now);
            }
            Err(eng::Unspelled::Lazy(names)) => {
                let ctx = q.context;
                match eng::type_lazies(name, body, &names, &mut held.typed, class_order(q), &mut |l| reg.force_lazy(bag, ctx, self, l)) {
                    Some(t) => *body = t,
                    None => held.untyped = true,
                }
                filling.read_cases_again();
                held.read.clear();
                return Ok(Asked::More);
            }
            Err(eng::Unspelled::Foreign(p)) if p != name && (eng::frame_open(p) || eng::is_deferred(p) || eng::is_free(p) || eng::is_standing(p) || eng::held_by_a_term(p)) => return Ok(Asked::Elsewhere),
            Err(eng::Unspelled::Spent) => return Ok(Asked::Nothing),
            Err(eng::Unspelled::Foreign(_) | eng::Unspelled::Refused(_)) => {
                held.unsolvable = true;
                filling.fill.holds_none();
                return Ok(Asked::More);
            }
        }
        let values = std::mem::take(&mut held.values);
        for without in [Without::Waits, Without::IsNever] {
            let asks: Vec<Ask> = held.calls.iter().filter(|h| without == Without::IsNever || now.contains(&h.send)).filter_map(|h| self.to_ask(h, filling, &values, without, q)).collect();
            if asks.is_empty() {
                continue;
            }
            let _waiting = filling.fill.tells_waiting(name, &filling.inside);
            for ask in asks {
                if !self.answer(reg, bag, q, body, filling, &mut held.answers, ask, waited_for)? {
                    return Ok(Asked::Elsewhere);
                }
            }
            held.values = values;
            return Ok(Asked::More);
        }
        held.values = values;
        let by_name = held.by_name.len();
        let unanswered = held.calls.iter().filter(|h| filling.at.get(&h.send).is_some_and(|i| !filling.sends[*i].cases.contains_key(&h.on)));
        held.by_name.extend(unanswered.map(|h| (h.send, h.on.clone())));
        Ok(if held.by_name.len() > by_name { Asked::More } else { Asked::Nothing })
    }

    /// The question the call `held` is still to be asked, its arguments read
    /// as `values` have them; `None` where one has no value to ask with, or
    /// the call has its answer.
    fn to_ask(&mut self, held: &Held, filling: &Filling, values: &Values, without: Without, q: &ReducerQuery) -> Option<Ask> {
        let i = *filling.at.get(&held.send)?;
        let answered = filling.sends[i].cases.contains_key(&held.on);
        // As it stands: what it passes may have closed since it was met.
        let Some(eng::AuxOp::Send(call)) = eng::aux_of(held.send).map(|a| a.op) else { return None };
        let mut args = call.args.clone();
        for a in args.iter_mut() {
            self.read_by_value(a, values, without, class_order(q));
            if a.names_a_pass() {
                return None;
            }
        }
        let question = (call.callee.clone(), held.on.clone(), call.demand, call.passes, args);
        let before = self.asked_for.get(&(held.send, held.on.clone())).map_or(&[][..], Vec::as_slice);
        let same = match before.len() > MOST_REPLACED {
            true => before.contains(&question),
            false => before.last() == Some(&question),
        };
        (!(same && answered)).then(|| Ask { held: held.clone(), call: *call, question })
    }

    /// The argument `a` with each unknown read as `values` have it.
    fn read_by_value(&mut self, a: &mut InferredType, values: &Values, without: Without, order: &dyn crate::solver::order::TypeOrder) {
        let read = a.rewrite_marked(NodeMark::Pass, order, &mut |_| None, &mut |n| match n {
            InferredType::Pending { pass } => match values.get(&*pass)? {
                Some(v) => Some(v.clone()),
                None => (without == Without::IsNever).then(least),
            },
            _ => None,
        });
        if let Some(read) = read {
            *a = read;
        }
        let Some(folded) = nested::folded(a, MOST_NESTED, order, &mut || self.name_pass()) else { return };
        let equations: Vec<eng::Equation> = folded.iter().map(|(name, t)| eng::Equation { name: *name, term: eng::EqTerm::Body(t) }).collect();
        if let Some((_, Some(v))) = eng::solve_frames_named(&equations, order, eng::Untyped::Anything, &|_| None).ok().and_then(|solved| solved.into_iter().next()) {
            *a = v;
        }
    }

    /// Ask `ask`, and give its call the answer as the case of its receiver.
    /// `false` where the body then waits for another system's name.
    fn answer(&mut self, reg: &ReducerRegistry, bag: &WitnessBag, q: &ReducerQuery, body: &InferredType, filling: &mut Filling, answers: &mut Answers, ask: Ask, waited_for: &dyn Fn(u32) -> bool) -> Result<bool, SendGap> {
        let Ask { held: Held { send, on, receiver }, call, question } = ask;
        // An answer before it may have left this one out.
        let Some(&i) = filling.at.get(&send) else { return Ok(true) };
        let asked = self.asked_for.entry((send, on.clone())).or_default();
        asked.push(question.clone());
        let replaces = asked.len() <= MOST_REPLACED;
        let rest = call.otherwise.clone().filter(|_| reg.may_not_overload(bag, q, &call.callee, &receiver));
        let asked = (question, rest);
        let ret = match answers.get(&asked) {
            Some(ret) => ret.clone(),
            None => {
                crate::util::ghost_stats::count("by_value.asked");
                let made = self.dispatches.enter(MetUnder::Call { call: send, on: on.clone(), by_name: false });
                eng::frame_opens(send);
                let asks = filling.fill.asks();
                let ret = reg.dispatch_send(bag, q, self, &call, receiver, asked.0.4.clone(), call.passes);
                drop(asks);
                eng::frame_closes(send);
                self.dispatches.leave(made);
                filling.moved = true;
                answers.insert(asked, ret.clone());
                ret
            }
        };
        let Some(reached) = ret.as_ref().map_or(Some(Vec::new()), |t| eng::reached_until(t, &filling.inside, waited_for)) else {
            // As where a call asked by name waits (`fill_sends_of`).
            let send = &mut filling.sends[i];
            send.cases.insert(on, ret);
            send.unfiled = true;
            self.file_cases(filling, true, q);
            if eng::reached_until(body, &Default::default(), waited_for).is_none() {
                return Ok(false);
            }
            filling.leave_out(i, 0);
            return Ok(true);
        };
        filling.take_in(reached, bag)?;
        let before = filling.sends[i].cases.get(&on).cloned();
        let again = before.is_some();
        let ret = match before {
            Some(before) if !replaces => {
                let of = |t: Option<InferredType>| t.unwrap_or(InferredType::Unknown);
                Some(crate::model::file_analysis::join(&of(before), &of(ret), class_order(q)))
            }
            _ => ret,
        };
        filling.fill(i, on, ret);
        if again {
            // What only the answer before reached goes with it.
            filling.on.written(send);
            filling.cut |= replaces;
        }
        Ok(true)
    }
}

impl Filling {
    /// Read each call's cases as filed: a solve rewrote them.
    fn read_cases_again(&mut self) {
        self.moved = true;
        for send in &mut self.sends {
            if let Some(held) = eng::aux_of(send.name).and_then(|a| a.op.cases().cloned()) {
                send.cases = held.into_iter().filter(|(k, _)| send.cases.contains_key(k)).collect();
            }
        }
    }
}
