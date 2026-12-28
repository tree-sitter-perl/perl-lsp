//! A dependency's answer to one asked key, kept as its equation system:
//! the chase solved as far as the dependency's own file decides it, with
//! the receiver and arguments free (`engine::free`) and every question the
//! file would put to the index held as an `Ask`. A reader loads it under
//! names of its own and answers it with its own receiver, arguments and
//! index (`ReducerRegistry::answer_residual`), never decoding the file.
//!
//! Only a system that names nothing of the file it came from is stored:
//! the names a query hands out, a lazy write's site, a call on a value or
//! on a sub of the file's own, a read of an attachment only that file can
//! read. Each refusal says which (`Unstorable`), so the reader decodes that
//! key and the count says what a richer form would buy.

use super::engine::{self, AskCall, Aux, AuxOp, Question};
use crate::model::file_analysis::{InferredType, WriteKey};
use crate::model::file_analysis::ObjectOf;
use crate::model::witnesses::reducers::{Handed, PassedArgs, PassedAs};
use crate::model::witnesses::{ArgCount, CallDemand, Callee, ConclusionKey, ProjectionStep, WitnessAttachment};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// One key's system: the answer's term and the equations of the aux
/// unknowns it reaches, the `i`-th named `engine::AUX_BASE + i`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredSystem {
    pub term: InferredType,
    pub eqs: Vec<StoredEq>,
}

impl StoredSystem {
    /// Whether the answer names nothing its caller passes but the object.
    pub fn names_no_argument(&self) -> bool {
        let receiver = engine::free(0).passes_named();
        self.eqs.iter().flat_map(names_in).chain(self.term.passes_named()).all(|n| !engine::is_free(n) || receiver.contains(&n))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredEq {
    pub base: InferredType,
    pub op: StoredOp,
}

/// `engine::AuxOp` with nothing of the query it was met in: a call keeps
/// its callee, places and demand, never the bag or site it was met at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StoredOp {
    Extend { hops: Vec<WriteKey>, value: Option<InferredType>, replaces: bool },
    /// A slot's writes laid over its base until they add nothing.
    Relay { writes: Vec<(Vec<WriteKey>, Option<InferredType>)> },
    /// `AuxOp::Opened`.
    Opened { by: super::engine::Escapes },
    Project(ProjectionStep),
    Reference { hash: bool },
    Ask { question: StoredQuestion, args: StoredArgs, arity: ArgCount, demand: StoredDemand, on_receiver: bool, otherwise: Option<InferredType> },
    /// A call on a value the system holds, by a callee every index names
    /// alike (`SendHome::Index`). Its cases are not kept: each is a lookup
    /// through the index, which can answer from another file, and a row is
    /// stamped by its own file alone (Residual.lean `closed_needed`). The
    /// reader fills them with its own index.
    Send { callee: Callee, args: StoredArgs, passes: ArgCount, demand: StoredDemand },
    /// A frame whose system reads the receiver or an argument: its body
    /// (the equation's `base`), solved once they are bound.
    Frame,
    /// `AuxOp::When`.
    When { holds: crate::model::witnesses::Holds, value: InferredType },
    /// `AuxOp::Blessed`. Its cases are the reader's to fill, as a call's are.
    Blessed(super::engine::Made),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredArgs {
    pub values: Vec<InferredType>,
    pub passed_as: Vec<PassedAs>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StoredDemand {
    pub demand: Option<CallDemand>,
    pub forwarded: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StoredQuestion {
    Call(Callee),
    Read(WitnessAttachment),
    /// `Question::Value`.
    Value { on: bool },
    /// The file's stated contract (`Question::Stated`). The row is valid
    /// as long as the bag stamp is, which covers the plugin witnesses that
    /// state it, and a change of plugin set clears every row.
    Stated(Box<crate::model::witnesses::ReturnExpr>),
    /// `Question::HoldsIf`.
    HoldsIf(super::listed::Calls),
    /// `Question::HoldsIfAny`.
    HoldsIfAny(super::listed::Calls),
    /// `Question::Spelled`.
    Spelled { writer: Option<Box<str>> },
}

/// Why a system stays with its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unstorable {
    /// A lazy write's right side: typed by its site in the file's bag.
    Lazy,
    /// A frame name the query handed out: its equation is not in the system.
    Frame,
    /// A frame set aside for a system that never closed here.
    Deferred,
    /// A call only the file's bag dispatches (a code value, a sub of its own).
    LocalCallee,
    /// A read of an attachment only the file can read.
    LocalRead,
    /// A call or question already answered: a solve's state, not an equation.
    Filled,
    /// The query's budget ran out, so its rewrites stopped short.
    Spent,
    /// A call on a value the system holds whose callee only the file's
    /// bag names (`SendHome::Bag`: a code value, a sub of the file's own).
    Send,
    /// A contract the file states that reads more of the file than it says
    /// (an attachment, the call it is entered under, an unknown of the
    /// file's): the reader cannot apply it alone.
    Stated,
}

/// What a reader passes for one key: the key, and the shape of its receiver
/// and arguments. A row answers any reader whose ask has this shape.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StoredKey {
    pub key: ConclusionKey,
    pub receiver: bool,
    pub nargs: u32,
    pub passed_as: Vec<PassedAs>,
    pub arity: ArgCount,
    pub demand: Option<CallDemand>,
}

/// How a digest spells what a row says: less what only a position in the
/// file decides.
pub struct Spell<'s> {
    /// The file's classes whose names say where they are written, in the
    /// order it declares them: each is spelled by its place among them.
    pub nameless: &'s [&'s str],
}

impl Spell<'_> {
    pub fn name(&self, name: &str) -> Option<String> {
        self.nameless.iter().position(|n| *n == name).map(|n| format!("#{n}"))
    }

    pub fn ty(&self, t: &InferredType) -> InferredType {
        let t = crate::model::surface::despan(t);
        if self.nameless.is_empty() {
            return t;
        }
        t.rewrite(&crate::model::file_analysis::Unordered, &mut |n: &InferredType| n.object_of().and_then(|of| Some(InferredType::ClassName(ObjectOf { class: self.name(&of.class)?, exact: of.exact }))), &mut |_| None).unwrap_or(t)
    }

    /// `s` with each such name in it respelled.
    pub fn text(&self, s: String) -> String {
        self.nameless.iter().enumerate().fold(s, |s, (n, name)| s.replace(name, &format!("#{n}")))
    }

    /// `x` with every string in it that is such a name respelled.
    pub(super) fn names_in(&self, x: &mut serde_json::Value) {
        use serde_json::Value;
        match x {
            Value::String(s) => s.clone_from(&self.name(s).unwrap_or_else(|| s.clone())),
            Value::Array(xs) => xs.iter_mut().for_each(|x| self.names_in(x)),
            Value::Object(o) => o.values_mut().for_each(|x| self.names_in(x)),
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
}

/// What a file keeps for one key: its system as `S`, the equations written
/// out for a reader elsewhere, or what one form of them is told by
/// (`Equations`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StoredRow<S = StoredSystem> {
    System(S),
    /// The file answers nothing for the key, whatever is passed.
    Nothing,
    /// Read the file itself for the key.
    Decode(Unstorable),
}

impl StoredRow {
    /// Whether the row says something about the file alone. A solve its
    /// budget cut says how far one query got, so it is kept for none.
    pub fn about_the_file(&self) -> bool {
        !matches!(self, StoredRow::Decode(Unstorable::Spent))
    }
}

impl Unstorable {
    pub fn tag(self) -> &'static str {
        match self {
            Unstorable::Lazy => "stored.refused.lazy",
            Unstorable::Frame => "stored.refused.frame",
            Unstorable::Deferred => "stored.refused.deferred",
            Unstorable::LocalCallee => "stored.refused.local_callee",
            Unstorable::LocalRead => "stored.refused.local_read",
            Unstorable::Filled => "stored.refused.filled",
            Unstorable::Spent => "stored.refused.spent",
            Unstorable::Send => "stored.refused.send",
            Unstorable::Stated => "stored.refused.stated",
        }
    }
}

/// Every name in `x` renamed by `map` (a name it leaves alone stays). A
/// `ref` string loses the expression it was read from: that is an
/// expression of the stored file, which only a read in that file's bag can
/// ask again, and a row is read in the asker's.
fn rename(x: &InferredType, map: &dyn Fn(u32) -> Option<u32>) -> InferredType {
    // Named before its parts are read, so a name `map` gives is never put
    // through `map` again: the two ranges overlap, and a join of what the
    // parts became can be one of them alone.
    x.rewrite(
        &crate::model::file_analysis::Unordered,
        &mut |n| match n {
            InferredType::Pending { pass } => Some(InferredType::pending(map(*pass).unwrap_or(*pass))),
            _ => None,
        },
        &mut |_| None,
    )
    .unwrap_or_else(|| x.clone())
}

/// `x` with no `ref` tag keeping the operand it was read off: a guard in the
/// file narrows by it, and no reader of a row has the guard.
fn without_operands(x: &InferredType) -> std::borrow::Cow<'_, InferredType> {
    let kept = x.rewrite(&crate::model::file_analysis::Unordered, &mut |_| None, &mut |n| match n {
        InferredType::RefTagOf { subject, site, via, of: Some(_), names } => {
            Some(InferredType::RefTagOf { subject: subject.clone(), site: *site, via: *via, of: None, names: names.clone() })
        }
        _ => None,
    });
    kept.map_or(std::borrow::Cow::Borrowed(x), std::borrow::Cow::Owned)
}

/// What in `x` names its file.
fn local_in(x: &InferredType) -> Option<Unstorable> {
    if x.holds_lazy() {
        return Some(Unstorable::Lazy);
    }
    let local = |p: u32| !engine::is_free(p) && !engine::is_aux(p) && !engine::is_deferred(p);
    x.passes_named().into_iter().any(local).then_some(Unstorable::Frame)
}

fn args_of(a: &PassedArgs) -> StoredArgs {
    StoredArgs { values: a.to_vec(), passed_as: a.passed_as().to_vec() }
}

fn demand_of(h: Handed) -> StoredDemand {
    StoredDemand { demand: h.demand, forwarded: h.forwarded }
}

/// `x` with each unknown in it named by `name`, less what no reader of a row
/// can use.
pub(super) fn portable(x: &InferredType, name: &dyn Fn(u32) -> Option<u32>) -> Result<InferredType, Unstorable> {
    let x = without_operands(x);
    match local_in(&x) {
        Some(why) => Err(why),
        None => Ok(rename(&x, name)),
    }
}

/// The equation of the unknown `k` as it stands in this query, each type in
/// it put through `to_local`.
pub(super) fn equation(k: u32, to_local: &dyn Fn(&InferredType) -> Result<InferredType, Unstorable>) -> Result<StoredEq, Unstorable> {
    let Some(Aux { base, op }) = engine::aux_of(k) else {
        let Some(body) = engine::deferred_body(k) else { return Err(Unstorable::Deferred) };
        return Ok(StoredEq { base: to_local(&body)?, op: StoredOp::Frame });
    };
    let args = |a: &PassedArgs| -> Result<StoredArgs, Unstorable> {
        let values = a.iter().map(to_local).collect::<Result<Vec<_>, _>>()?;
        Ok(StoredArgs { values, ..args_of(a) })
    };
    let op = match op {
        AuxOp::Extend { hops, value, replaces } => {
            StoredOp::Extend { hops, value: value.as_ref().map(to_local).transpose()?, replaces }
        }
        AuxOp::Relay { writes } => StoredOp::Relay {
            writes: writes
                .into_iter()
                .map(|(hops, v)| Ok((hops, v.as_ref().map(to_local).transpose()?)))
                .collect::<Result<Vec<_>, Unstorable>>()?,
        },
        AuxOp::Opened { by } => StoredOp::Opened { by },
        AuxOp::Project(step) => StoredOp::Project(step),
        AuxOp::Member(read) => StoredOp::Project(read.step),
        AuxOp::Reference { hash } => StoredOp::Reference { hash },
        AuxOp::When { holds, value } => StoredOp::When { holds, value: to_local(&value)? },
        AuxOp::Blessed(of) => StoredOp::Blessed(engine::Made { inside: to_local(&of.made.inside)?, ..of.made }),
        AuxOp::Send(call) => match call.home {
            engine::SendHome::Index => StoredOp::Send { callee: call.callee, args: args(&call.args)?, passes: call.passes, demand: demand_of(call.demand) },
            engine::SendHome::Bag(_) => return Err(Unstorable::Send),
        },
        AuxOp::Ask(ask) => {
            if ask.answer.as_ref().is_some_and(|a| *a != engine::outside()) {
                return Err(Unstorable::Filled);
            }
            let question = match ask.question {
                Question::Call(c) if c.is_portable() => StoredQuestion::Call(c),
                Question::Call(_) => return Err(Unstorable::LocalCallee),
                Question::Read(att) if ConclusionKey::from_attachment(&att).is_some() => StoredQuestion::Read(att),
                Question::Read(_) => return Err(Unstorable::LocalRead),
                Question::Value { on } => StoredQuestion::Value { on },
                Question::Stated(re) if re.stands_alone() => StoredQuestion::Stated(re),
                Question::Stated(_) => return Err(Unstorable::Stated),
                Question::HoldsIf(waits) => StoredQuestion::HoldsIf(waits),
                Question::HoldsIfAny(waits) => StoredQuestion::HoldsIfAny(waits),
                Question::Spelled { writer } => StoredQuestion::Spelled { writer },
            };
            StoredOp::Ask {
                question,
                args: args(&ask.args)?,
                arity: ask.arity,
                demand: demand_of(ask.demand),
                on_receiver: ask.on_receiver,
                otherwise: ask.otherwise.as_ref().map(to_local).transpose()?,
            }
        }
    };
    Ok(StoredEq { base: to_local(&base)?, op })
}

/// `t`'s system as it stands in this query, spelled to be stored.
pub fn store(t: &InferredType) -> Result<StoredSystem, Unstorable> {
    if crate::util::query_budget::spent().is_some() {
        return Err(Unstorable::Spent);
    }
    // An unknown is stored once a stored term names it, so a row holds no
    // equation its answer does not reach: a reader would load it, and no
    // system would ever take it.
    let local: std::cell::RefCell<(HashMap<u32, u32>, Vec<u32>)> = Default::default();
    let name_locally = |n: u32| {
        engine::is_unknown(n).then(|| {
            let (names, reached) = &mut *local.borrow_mut();
            *names.entry(n).or_insert_with(|| {
                reached.push(n);
                engine::AUX_BASE + reached.len() as u32 - 1
            })
        })
    };
    let to_local = |x: &InferredType| portable(x, &name_locally);
    let term = to_local(t)?;
    let mut eqs = Vec::new();
    loop {
        let Some(k) = local.borrow().1.get(eqs.len()).copied() else { break };
        eqs.push(equation(k, &to_local)?);
    }
    if crate::util::query_budget::spent().is_some() {
        return Err(Unstorable::Spent);
    }
    Ok(StoredSystem { term, eqs })
}

/// The stored system read back under aux names of this query's own: its
/// term, holding them. `None` when the query's budget stops the renaming
/// short (a half-renamed system would name another query's unknowns).
pub fn load(s: &StoredSystem) -> Option<InferredType> {
    load_named(s).map(|(term, _)| term)
}

/// [`load`], with the name each equation was given.
fn load_named(s: &StoredSystem) -> Option<(InferredType, Vec<u32>)> {
    let placeholder = || Aux { base: InferredType::Unknown, op: AuxOp::Reference { hash: false } };
    let names: Vec<u32> = s.eqs.iter().map(|_| engine::adopt_aux(placeholder())).collect();
    let map = |n: u32| n.checked_sub(engine::AUX_BASE).and_then(|i| names.get(i as usize).copied());
    let read = |x: &InferredType| rename(x, &map);
    let args = |a: &StoredArgs| PassedArgs::passed_like(a.values.iter().map(read).collect(), &a.passed_as);
    let handed = |d: StoredDemand| Handed { demand: d.demand, forwarded: d.forwarded };
    for (eq, name) in s.eqs.iter().zip(&names) {
        let op = match &eq.op {
            StoredOp::Frame => {
                engine::forget_aux(&[*name]);
                engine::defer_frame(*name, read(&eq.base));
                continue;
            }
            StoredOp::Extend { hops, value, replaces } => {
                AuxOp::Extend { hops: hops.clone(), value: value.as_ref().map(read), replaces: *replaces }
            }
            StoredOp::Relay { writes } => AuxOp::Relay { writes: writes.iter().map(|(hops, v)| (hops.clone(), v.as_ref().map(read))).collect() },
            StoredOp::Opened { by } => AuxOp::Opened { by: by.clone() },
            StoredOp::Project(step) => AuxOp::read(step.clone()),
            StoredOp::Reference { hash } => AuxOp::Reference { hash: *hash },
            StoredOp::When { holds, value } => AuxOp::When { holds: holds.clone(), value: read(value) },
            StoredOp::Blessed(made) => AuxOp::Blessed(Box::new(engine::BlessedAs { made: engine::Made { inside: read(&made.inside), ..made.clone() }, cases: Vec::new() })),
            // A loaded call was met at no site of the reader's.
            StoredOp::Send { callee, args: a, passes, demand } => AuxOp::Send(Box::new(engine::SendCall {
                site: tree_sitter::Point::new(0, 0),
                callee: callee.clone(),
                args: args(a),
                passes: *passes,
                demand: handed(*demand),
                home: engine::SendHome::Index,
                cases: Vec::new(),
            })),
            StoredOp::Ask { question, args: a, arity, demand, on_receiver, otherwise } => AuxOp::Ask(Box::new(AskCall {
                question: match question {
                    StoredQuestion::Call(c) => Question::Call(c.clone()),
                    StoredQuestion::Read(att) => Question::Read(att.clone()),
                    StoredQuestion::Value { on } => Question::Value { on: *on },
                    StoredQuestion::Stated(re) => Question::Stated(re.clone()),
                    StoredQuestion::HoldsIf(waits) => Question::HoldsIf(waits.clone()),
                    StoredQuestion::HoldsIfAny(waits) => Question::HoldsIfAny(waits.clone()),
                    StoredQuestion::Spelled { writer } => Question::Spelled { writer: writer.clone() },
                },
                args: args(a),
                arity: *arity,
                demand: handed(*demand),
                on_receiver: *on_receiver,
                answer: None,
                otherwise: otherwise.as_ref().map(read),
            })),
        };
        engine::set_aux(*name, Aux { base: read(&eq.base), op });
    }
    let term = read(&s.term);
    if crate::util::query_budget::spent().is_some() {
        engine::forget_aux(&names);
        return None;
    }
    Some((term, names))
}

/// `s` with each element of a list that is anything whatever its caller passes
/// read as that, and what nothing names after that dropped.
///
/// `my ($x, @r) = @_` keeps the arguments in a list, and in a loop that writes
/// `@r` a read of `$r[1]` is anything, whatever was passed. Left as the read it
/// is, it names every argument, so each call that passes an unknown is a
/// question of its own, and so is each call beneath it.
///
/// What the solver answers alone is monotone in the free unknowns, so an
/// element that is already the top with some value passed that nobody looked
/// into is the top with any (formalisms `Solver/BothEnds.lean`).
///
/// `frame`: a name no unknown has.
pub fn without_unread(s: StoredSystem, order: &dyn crate::model::file_analysis::TypeOrder, frame: u32) -> Result<StoredSystem, Unstorable> {
    // Only a call asks a question of its own for what it is passed.
    if !s.eqs.iter().any(|eq| matches!(eq.op, StoredOp::Send { .. } | StoredOp::Ask { .. })) {
        return Ok(s);
    }
    let anything = anything_whatever_is_passed(&s, order, frame);
    if anything.is_empty() {
        return Ok(s);
    }
    let Some((term, names)) = load_named(&s) else { return Err(Unstorable::Spent) };
    let value = |n: u32| names.iter().position(|m| *m == n).filter(|i| anything.contains(i)).map(|_| top());
    let read = store(&engine::bind_names(&term, order, &value));
    engine::forget_aux(&names);
    read
}

/// Anything, or nothing there: what every value is below.
fn top() -> InferredType {
    InferredType::Hopefully(Box::new(InferredType::Unknown))
}

/// The reads of one element of a list in `s` that are the top whatever is
/// passed.
fn anything_whatever_is_passed(s: &StoredSystem, order: &dyn crate::model::file_analysis::TypeOrder, frame: u32) -> Vec<usize> {
    let alone = answered_alone(s);
    let on_a_caller = reaches_a_caller(s);
    let elements: Vec<usize> = (0..s.eqs.len())
        .filter(|i| alone[*i] && on_a_caller[*i] && matches!(&s.eqs[*i].op, StoredOp::Project(step) if step.reads_one_of_a_list()))
        .collect();
    if elements.is_empty() {
        return elements;
    }
    let all = StoredSystem { term: listed(elements.iter().map(|i| InferredType::pending(engine::AUX_BASE + *i as u32))), eqs: s.eqs.clone() };
    let Some((term, names)) = load_named(&all) else { return Vec::new() };
    // What is not asked may hold what is, and would be solved with it.
    engine::forget_aux(&(0..names.len()).filter(|i| !alone[*i]).map(|i| names[i]).collect::<Vec<_>>());
    let term = engine::instantiate(&term, order, &|n| Some(some_value(n)));
    let solved = engine::solve_frame(frame, &term, order, engine::Untyped::RefusedAndUncut, &|_| None);
    engine::forget_aux(&names);
    let Ok((_, solved)) = solved else { return Vec::new() };
    elements.into_iter().filter(|i| solved.iter().any(|(n, v)| *n == names[*i] && *v == Some(top()))).collect()
}

/// A value of its own for the free unknown `n`, which nothing is known of and
/// no solve that answers has looked into (`Untyped::Refused`).
fn some_value(n: u32) -> InferredType {
    use crate::model::witnesses::{BagId, LazyRhs, RightSides, Span};
    let at = tree_sitter::Point::new(n as usize, 0);
    InferredType::Lazy(RightSides::from(LazyRhs {
        bag: BagId::Unnamed,
        file: None,
        expr: WitnessAttachment::Expr(Span { start: at, end: at }),
        slot: None,
        point: None,
        arity: ArgCount::NoCall,
        demand: None,
        receiver: None,
        args: Default::default(),
        opened: false,
    }))
}

fn listed(of: impl Iterator<Item = InferredType>) -> InferredType {
    use crate::model::file_analysis::{Held, ListForm, Seq, SharedSeq};
    InferredType::Sequence(Seq::tuple(SharedSeq::new(of.map(Held::new).collect()), ListForm::Values))
}

/// Every name in `eq`.
fn names_in(eq: &StoredEq) -> impl Iterator<Item = u32> + '_ {
    let terms: Vec<&InferredType> = match &eq.op {
        StoredOp::Extend { value, .. } => value.iter().collect(),
        StoredOp::Relay { writes } => writes.iter().filter_map(|(_, v)| v.as_ref()).collect(),
        StoredOp::When { value, .. } => vec![value],
        StoredOp::Blessed(made) => vec![&made.inside],
        StoredOp::Send { args, .. } => args.values.iter().collect(),
        StoredOp::Ask { args, otherwise, .. } => args.values.iter().chain(otherwise).collect(),
        StoredOp::Opened { .. } | StoredOp::Project(_) | StoredOp::Reference { .. } | StoredOp::Frame => Vec::new(),
    };
    std::iter::once(&eq.base).chain(terms).flat_map(|t| t.passes_named())
}

/// Which equations of `s` the solver answers with no call made, no question
/// asked and no class looked at, in them or in any they read.
fn answered_alone(s: &StoredSystem) -> Vec<bool> {
    let mut alone: Vec<bool> = s.eqs.iter().map(|eq| match &eq.op {
        StoredOp::Project(step) => step.reads_a_list_alone(),
        // A test of a class says no of a value nothing is known of.
        StoredOp::When { holds, .. } => matches!(holds, crate::model::witnesses::Holds::Length(_)),
        StoredOp::Extend { .. } | StoredOp::Relay { .. } | StoredOp::Opened { .. } | StoredOp::Reference { .. } | StoredOp::Frame => true,
        StoredOp::Send { .. } | StoredOp::Ask { .. } | StoredOp::Blessed(_) => false,
    }).collect();
    spread(s, &mut alone, false);
    alone
}

/// Which equations of `s` read what the caller passes, or one that does.
fn reaches_a_caller(s: &StoredSystem) -> Vec<bool> {
    let mut reaches: Vec<bool> = s.eqs.iter().map(|eq| names_in(eq).any(engine::is_free)).collect();
    spread(s, &mut reaches, true);
    reaches
}

/// Give `mark` to every equation that reads one marked so.
fn spread(s: &StoredSystem, marks: &mut [bool], mark: bool) {
    let mut readers: Vec<Vec<usize>> = vec![Vec::new(); s.eqs.len()];
    for (i, eq) in s.eqs.iter().enumerate() {
        for of in names_in(eq).filter_map(|n| n.checked_sub(engine::AUX_BASE)) {
            readers[of as usize].push(i);
        }
    }
    let mut from: Vec<usize> = (0..marks.len()).filter(|i| marks[*i] == mark).collect();
    while let Some(i) = from.pop() {
        for r in &readers[i] {
            if marks[*r] != mark {
                marks[*r] = mark;
                from.push(*r);
            }
        }
    }
}
