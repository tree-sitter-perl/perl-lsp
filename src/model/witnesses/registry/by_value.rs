//! Calls that pass a value still being solved, asked for what it comes to.
//!
//! A call is dispatched on what its receiver is, one case for each. What it
//! passes could go along by name as long as it is unsolved, but in a circle
//! of methods that hand an argument on, each way round is another name for one
//! value: the work follows the ways through the circle, not its methods. So
//! a call that passes a value still being solved is held back, unless it
//! comes back round, where a round call stands for it. Once nothing else of
//! the system can be filled, the system is solved with the cases in hand,
//! each call held back is asked for the values its arguments have there, and
//! the solve goes on with the answers, until no call is asked anything new.
//!
//! The answer is the one walking every way gives, in whatever order the calls
//! are asked (`docs/adr/stored-equations.md` §Calls asked by value).

use super::super::solver::engine as eng;
use super::*;
use crate::solver::value::nested;

/// How many containers down an argument is told whole. Past that its places
/// are told by the last step to them (`nested::folded`), or a sub that hands
/// itself its argument in one more hash is never done
/// (`Net::Ping->new({host => $host})`).
const MOST_NESTED: usize = 3;

/// A callee asked on a receiver for some values.
pub(super) type Question = (Callee, eng::Receiver, Handed, ArgCount, PassedArgs);

/// The calls one fill holds back, each on one receiver.
#[derive(Default)]
pub(super) struct HeldBack {
    calls: Vec<Held>,
    met: QuerySet<(u32, eng::Receiver)>,
    typed: eng::TypedLazies,
    /// The system, kept solved as far as its calls are answered.
    open: Option<eng::OpenSolve>,
    /// Some right side can't be typed here, and stands for anything.
    untyped: bool,
    /// Calls that go by name after all: what they pass is none of the
    /// system's to solve.
    by_name: QuerySet<(u32, eng::Receiver)>,
    /// Calls the engine last answered nothing for. Each reads as nothing yet
    /// while others are still to be asked, and as anything once none is: read
    /// as anything at once, what it is passed on to would be asked for that,
    /// or not, by which call is asked first.
    unanswered: QuerySet<(u32, eng::Receiver)>,
    /// The system can't be solved, so every call goes by name.
    unsolvable: bool,
    /// What the unknowns come to that the arguments read so far reach, each
    /// as last solved.
    values: Values,
    /// The calls whose arguments were read, and what was written since: only
    /// what reads that is read again. Each time the whole system would be
    /// solved for a few arguments (bigint.pm: 14,000 unknowns, eight times).
    read: QuerySet<u32>,
    /// What each argument is told as that nests past `MOST_NESTED`: a call is
    /// looked at again each time what it passes may have grown.
    folded: QueryMap<InferredType, InferredType>,
    /// The calls that were to wait for another's answer.
    put_off: QuerySet<u32>,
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
    /// passes.
    pub(super) fn waits_for_value(&self, send: u32, op: &eng::AuxOp, on: &eng::Receiver) -> bool {
        let eng::AuxOp::Send(call) = op else { return false };
        !self.unsolvable
            && call.passes_unsolved()
            && !self.by_name.contains(&(send, on.clone()))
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
        let changed = eng::readers_of(&written, &system, (name, body));
        let mut now: QuerySet<u32> = Default::default();
        let mut passed: Vec<InferredType> = Vec::new();
        for send in held.calls.iter().map(|h| h.send).filter(|n| system.contains(n)) {
            let Some(eng::AuxOp::Send(call)) = eng::aux_of(send).map(|a| a.op) else { continue };
            let moved = |t: &InferredType| t.passes_named().iter().any(|n| *n == name || changed.contains(n));
            if (!held.read.contains(&send) || call.args.iter().any(moved)) && now.insert(send) {
                passed.extend(call.args.iter().cloned());
            }
        }
        match eng::OpenSolve::read(&mut held.open, &passed, &written, name, body, class_order(q), untyped) {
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
        let put_off = std::mem::take(&mut held.put_off);
        let mut folded = std::mem::take(&mut held.folded);
        for without in [Without::Waits, Without::IsNever] {
            let asks: Vec<Ask> = held.calls.iter().filter(|h| without == Without::IsNever || put_off.contains(&h.send) || now.contains(&h.send)).filter_map(|h| self.to_ask(h, filling, &values, &held.unanswered, &mut folded, without, q)).collect();
            if asks.is_empty() {
                continue;
            }
            // What the rest pass is still to grow by these.
            let first = eng::waiting_for_none(&asks.iter().map(|a| a.held.send).collect(), &system, (name, body));
            let (asks, put_off): (Vec<Ask>, Vec<Ask>) = asks.into_iter().partition(|a| first.contains(&a.held.send));
            crate::util::ghost_stats::add_n("by_value.put_off", put_off.len() as u64);
            held.put_off = put_off.iter().map(|a| a.held.send).collect();
            let _waiting = filling.fill.tells_waiting(name, &filling.inside);
            for ask in asks {
                if !self.answer(reg, bag, q, name, body, filling, &mut held.unanswered, ask, waited_for)? {
                    return Ok(Asked::Elsewhere);
                }
            }
            held.values = values;
            held.folded = folded;
            return Ok(Asked::More);
        }
        held.values = values;
        held.folded = folded;
        let unanswered: Vec<_> = held.unanswered.drain().filter_map(|(send, on)| Some((*filling.at.get(&send)?, on))).collect();
        if !unanswered.is_empty() {
            for (i, on) in unanswered {
                filling.widen(i, on, None, q);
            }
            return Ok(Asked::More);
        }
        let by_name = held.by_name.len();
        let unanswered = held.calls.iter().filter(|h| filling.at.get(&h.send).is_some_and(|i| !filling.sends[*i].cases.contains_key(&h.on)));
        held.by_name.extend(unanswered.map(|h| (h.send, h.on.clone())));
        Ok(if held.by_name.len() > by_name { Asked::More } else { Asked::Nothing })
    }

    /// The question the call `held` is still to be asked, its arguments read
    /// as `values` have them; `None` where one has no value to ask with, or
    /// the call has its answer.
    fn to_ask(&mut self, held: &Held, filling: &Filling, values: &Values, unanswered: &QuerySet<(u32, eng::Receiver)>, folded: &mut QueryMap<InferredType, InferredType>, without: Without, q: &ReducerQuery) -> Option<Ask> {
        let i = *filling.at.get(&held.send)?;
        let answered = filling.sends[i].cases.contains_key(&held.on) || unanswered.contains(&(held.send, held.on.clone()));
        // As it stands: what it passes may have closed since it was met.
        let Some(eng::AuxOp::Send(call)) = eng::aux_of(held.send).map(|a| a.op) else { return None };
        let mut args = call.args.clone();
        for a in args.iter_mut() {
            self.read_by_value(a, values, folded, without, class_order(q));
            if a.names_a_pass() {
                return None;
            }
        }
        let question = (call.callee.clone(), held.on.clone(), call.demand, call.passes, args);
        let before = self.asked_for.get(&(held.send, held.on.clone())).map_or(&[][..], Vec::as_slice);
        let same = before.contains(&question);
        (!(same && answered)).then(|| Ask { held: held.clone(), call: *call, question })
    }

    /// The argument `a` with each unknown read as `values` have it.
    fn read_by_value(&mut self, a: &mut InferredType, values: &Values, told: &mut QueryMap<InferredType, InferredType>, without: Without, order: &dyn crate::solver::order::TypeOrder) {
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
        if let Some(known) = told.get(a) {
            *a = known.clone();
            return;
        }
        let Some(folded) = nested::folded(a, MOST_NESTED, order, &mut || self.name_pass()) else { return };
        let equations: Vec<eng::Equation> = folded.iter().map(|(name, t)| eng::Equation { name: *name, term: eng::EqTerm::Body(t) }).collect();
        if let Some((_, Some(v))) = eng::solve_frames_named(&equations, order, eng::Untyped::Anything, &|_| crate::model::file_analysis::GoesBy::by(None)).ok().and_then(|solved| solved.into_iter().next()) {
            told.insert(std::mem::replace(a, v.clone()), v);
        }
    }

    /// Ask `ask`, and give its call the answer as the case of its receiver.
    /// `false` where the body then waits for another system's name.
    fn answer(&mut self, reg: &ReducerRegistry, bag: &WitnessBag, q: &ReducerQuery, fill: u32, body: &InferredType, filling: &mut Filling, unanswered: &mut QuerySet<(u32, eng::Receiver)>, ask: Ask, waited_for: &dyn Fn(u32) -> bool) -> Result<bool, SendGap> {
        let Ask { held: Held { send, on, receiver }, call, question } = ask;
        // An answer before it may have left this one out.
        let Some(&i) = filling.at.get(&send) else { return Ok(true) };
        let asked = self.asked_for.entry((send, on.clone())).or_default();
        asked.push(question.clone());
        crate::util::ghost_stats::count("by_value.asked");
        let made = self.dispatches.enter(MetUnder::Call { call: send, on: on.clone() });
        eng::frame_opens(send);
        let asks = filling.fill.asks();
        let ret = self.ask_method(reg, bag, q, fill, &call, receiver, question.4).answer();
        drop(asks);
        eng::frame_closes(send);
        self.dispatches.leave(made);
        filling.moved = true;
        let Some(ret) = ret else {
            unanswered.insert((send, on));
            return Ok(true);
        };
        unanswered.remove(&(send, on.clone()));
        let Some(reached) = eng::reached_until(&ret, &filling.inside, waited_for) else {
            // As where a call asked by name waits (`fill_sends_of`).
            let send = &mut filling.sends[i];
            send.cases.insert(on, Some(ret));
            send.unfiled = true;
            self.file_cases(filling, true, q);
            if eng::reached_until(body, &Default::default(), waited_for).is_none() {
                return Ok(false);
            }
            filling.leave_out(i, 0);
            return Ok(true);
        };
        filling.take_in(reached, bag)?;
        filling.widen(i, on, Some(ret), q);
        Ok(true)
    }
}

impl Filling {
    /// Give the call `send` the answer `ret` on `on`, beside what it answered
    /// for less: a case only grows, so nothing that read it is solved again
    /// from nothing.
    fn widen(&mut self, send: usize, on: eng::Receiver, ret: Option<InferredType>, q: &ReducerQuery) {
        let before = self.sends[send].cases.get(&on).cloned();
        if before.is_some() {
            self.on.written(self.sends[send].name);
        }
        let ret = match before {
            Some(before) => {
                let of = |t: Option<InferredType>| t.unwrap_or(InferredType::Unknown);
                Some(crate::model::file_analysis::join(&of(before), &of(ret), class_order(q)))
            }
            None => ret,
        };
        self.fill(send, on, ret);
    }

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
