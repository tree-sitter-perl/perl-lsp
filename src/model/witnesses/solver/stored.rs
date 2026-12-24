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
use crate::model::witnesses::reducers::{Handed, PassedArgs};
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
    Opened { by: Vec<(Vec<WriteKey>, bool)> },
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
    When { class: String, value: InferredType },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredArgs {
    pub values: Vec<InferredType>,
    pub gives: Vec<crate::model::file_analysis::EntryGives>,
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
    /// The file's stated contract (`Question::Stated`). The row is valid
    /// as long as the bag stamp is, which covers the plugin witnesses that
    /// state it, and a change of plugin set clears every row.
    Stated(Box<crate::model::witnesses::ReturnExpr>),
    /// `Question::HoldsIf`.
    HoldsIf(Vec<u32>),
    /// `Question::HoldsIfAny`.
    HoldsIfAny(Vec<u32>),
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
    /// A union was cut to unknown before the reader's index could say one of
    /// its classes takes in another (`TypeOrder::note_early_cut`).
    CutEarly,
}

/// What a reader passes for one key: the key, and the shape of its receiver
/// and arguments. A row answers any reader whose ask has this shape.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StoredKey {
    pub key: ConclusionKey,
    pub receiver: bool,
    pub nargs: u32,
    pub gives: Vec<crate::model::file_analysis::EntryGives>,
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
        t.rewrite(&crate::model::file_analysis::Unordered, &mut |n: &InferredType| n.class_name().and_then(|c| self.name(c)).map(InferredType::ClassName), &mut |_| None).unwrap_or(t)
    }

    /// `s` with each such name in it respelled.
    pub fn text(&self, s: String) -> String {
        self.nameless.iter().enumerate().fold(s, |s, (n, name)| s.replace(name, &format!("#{n}")))
    }

    /// `x` with every string in it that is such a name respelled.
    fn names_in(&self, x: &mut serde_json::Value) {
        use serde_json::Value;
        match x {
            Value::String(s) => s.clone_from(&self.name(s).unwrap_or_else(|| s.clone())),
            Value::Array(xs) => xs.iter_mut().for_each(|x| self.names_in(x)),
            Value::Object(o) => o.values_mut().for_each(|x| self.names_in(x)),
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
}

/// What a file keeps for one key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StoredRow {
    System(StoredSystem),
    /// The file answers nothing for the key, whatever is passed.
    Nothing,
    /// Read the file itself for the key.
    Decode(Unstorable),
}

impl StoredRow {
    /// How much the row's equations write out, each type in them by what it
    /// holds (`held_nodes`): one equation can name every arm the ones before
    /// it joined.
    pub fn written(&self) -> usize {
        let StoredRow::System(sys) = self else { return 0 };
        let op = |op: &StoredOp| -> usize {
            match op {
                StoredOp::Extend { value, .. } => value.iter().map(|t| t.held_nodes()).sum(),
                StoredOp::Relay { writes } => writes.iter().filter_map(|(_, v)| v.as_ref()).map(|t| t.held_nodes()).sum(),
                StoredOp::Ask { args, otherwise, .. } => args.values.iter().chain(otherwise).map(|t| t.held_nodes()).sum(),
                StoredOp::Send { args, .. } => args.values.iter().map(|t| t.held_nodes()).sum(),
                StoredOp::When { value, .. } => value.held_nodes(),
                StoredOp::Opened { .. } | StoredOp::Project(_) | StoredOp::Reference { .. } | StoredOp::Frame => 0,
            }
        };
        sys.eqs.iter().map(|e| e.base.held_nodes() + op(&e.op)).sum()
    }

    /// A digest of what the row says, each type in it as `spell` spells it:
    /// two rows with one digest answer every reader alike. The names of a
    /// recursion's defs are presentation and take no part (`InferredType`'s
    /// `Hash`). `None` for a row that is no system of its own: what the key
    /// answers is then the file's to say.
    ///
    /// `waits` takes the calls the row's values wait on (`HoldsIf`) in the
    /// order it meets them, and the digest says only which is which: what
    /// each call is belongs to the asker, who digests it beside this.
    pub fn digest(&self, spell: &Spell, waits: &mut Vec<u32>) -> Option<u64> {
        use std::hash::{Hash, Hasher};
        struct Digest<'s> {
            h: std::collections::hash_map::DefaultHasher,
            spell: &'s Spell<'s>,
        }
        impl std::io::Write for Digest<'_> {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.h.write(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl Digest<'_> {
            fn ty(&mut self, t: &InferredType) {
                crate::solver::shared::hashed_whole(&self.spell.ty(t), &mut self.h);
            }
            fn opt(&mut self, t: &Option<InferredType>) {
                t.is_some().hash(&mut self.h);
                t.iter().for_each(|t| self.ty(t));
            }
            /// What names no type, by its wire form.
            fn plain(&mut self, x: &impl Serialize) {
                if self.spell.nameless.is_empty() {
                    let _ = bincode::serialize_into(&mut *self, x);
                } else if let Ok(mut x) = serde_json::to_value(x) {
                    self.spell.names_in(&mut x);
                    x.to_string().hash(&mut self.h);
                }
            }
            fn args(&mut self, a: &StoredArgs) {
                a.values.len().hash(&mut self.h);
                a.values.iter().for_each(|t| self.ty(t));
                self.plain(&a.gives);
            }
        }
        let sys = match self {
            StoredRow::Nothing => return Some(0),
            StoredRow::Decode(_) => return None,
            StoredRow::System(sys) => sys,
        };
        let mut d = Digest { h: Default::default(), spell };
        d.ty(&sys.term);
        for StoredEq { base, op } in &sys.eqs {
            d.ty(base);
            std::mem::discriminant(op).hash(&mut d.h);
            match op {
                StoredOp::Extend { hops, value, replaces } => {
                    d.plain(&(hops, replaces));
                    d.opt(value);
                }
                StoredOp::Relay { writes } => writes.iter().for_each(|(hops, v)| {
                    d.plain(hops);
                    d.opt(v);
                }),
                StoredOp::Opened { by } => d.plain(by),
                StoredOp::Project(step) => d.plain(step),
                StoredOp::Reference { hash } => d.plain(hash),
                StoredOp::Ask { question, args, arity, demand, on_receiver, otherwise } => {
                    match question {
                        StoredQuestion::HoldsIf(on) | StoredQuestion::HoldsIfAny(on) => {
                            let mut place = |w: &u32| {
                                waits.iter().position(|x| x == w).unwrap_or_else(|| {
                                    waits.push(*w);
                                    waits.len() - 1
                                }) as u32
                            };
                            let on: Vec<u32> = on.iter().map(&mut place).collect();
                            let placed = match question {
                                StoredQuestion::HoldsIfAny(_) => StoredQuestion::HoldsIfAny(on),
                                _ => StoredQuestion::HoldsIf(on),
                            };
                            d.plain(&(placed, arity, demand, on_receiver));
                        }
                        question => d.plain(&(question, arity, demand, on_receiver)),
                    }
                    d.args(args);
                    d.opt(otherwise);
                }
                StoredOp::Send { callee, args, passes, demand } => {
                    d.plain(&(callee, passes, demand));
                    d.args(args);
                }
                StoredOp::Frame => {}
                StoredOp::When { class, value } => {
                    d.plain(class);
                    d.ty(value);
                }
            }
        }
        Some(d.h.finish())
    }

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
            Unstorable::CutEarly => "stored.refused.cut_early",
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
            InferredType::Pending { pass, so_far, part } => {
                let so_far = so_far.as_ref().map(|t| Box::new(rename(t, map)));
                Some(InferredType::Pending { pass: map(*pass).unwrap_or(*pass), so_far, part: part.clone() })
            }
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
    let mut why = None;
    x.any_node(&mut |n| {
        why = match n {
            InferredType::Lazy(_) => Some(Unstorable::Lazy),
            InferredType::Pending { pass, .. } if !engine::is_free(*pass) && !engine::is_aux(*pass) && !engine::is_deferred(*pass) => Some(Unstorable::Frame),
            _ => None,
        };
        why.is_some()
    });
    why
}

fn args_of(a: &PassedArgs) -> StoredArgs {
    StoredArgs { values: a.to_vec(), gives: a.gives().to_vec() }
}

fn demand_of(h: Handed) -> StoredDemand {
    StoredDemand { demand: h.demand, forwarded: h.forwarded }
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
    let to_local = |x: &InferredType| -> Result<InferredType, Unstorable> {
        let x = without_operands(x);
        if let Some(why) = local_in(&x) {
            return Err(why);
        }
        Ok(rename(&x, &name_locally))
    };
    let term = to_local(t)?;
    let mut eqs = Vec::new();
    loop {
        let Some(k) = local.borrow().1.get(eqs.len()).copied() else { break };
        let k = &k;
        let Some(Aux { base, op }) = engine::aux_of(*k) else {
            let Some(body) = engine::deferred_body(*k) else { return Err(Unstorable::Deferred) };
            eqs.push(StoredEq { base: to_local(&body)?, op: StoredOp::Frame });
            continue;
        };
        let args = |a: &PassedArgs| -> Result<StoredArgs, Unstorable> {
            let values = a.iter().map(&to_local).collect::<Result<Vec<_>, _>>()?;
            Ok(StoredArgs { values, ..args_of(a) })
        };
        let op = match op {
            AuxOp::Extend { hops, value, replaces } => {
                StoredOp::Extend { hops, value: value.as_ref().map(&to_local).transpose()?, replaces }
            }
            AuxOp::Relay { writes } => StoredOp::Relay {
                writes: writes
                    .into_iter()
                    .map(|(hops, v)| Ok((hops, v.as_ref().map(&to_local).transpose()?)))
                    .collect::<Result<Vec<_>, Unstorable>>()?,
            },
            AuxOp::Opened { by } => StoredOp::Opened { by },
            AuxOp::Project(step) => StoredOp::Project(step),
            AuxOp::Member(read) => StoredOp::Project(read.step),
            AuxOp::Reference { hash } => StoredOp::Reference { hash },
            AuxOp::When { class, value } => StoredOp::When { class, value: to_local(&value)? },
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
                    Question::Stated(re) if re.stands_alone() => StoredQuestion::Stated(re),
                    Question::Stated(_) => return Err(Unstorable::Stated),
                    Question::HoldsIf(waits) => StoredQuestion::HoldsIf(waits),
                    Question::HoldsIfAny(waits) => StoredQuestion::HoldsIfAny(waits),
                };
                StoredOp::Ask {
                    question,
                    args: args(&ask.args)?,
                    arity: ask.arity,
                    demand: demand_of(ask.demand),
                    on_receiver: ask.on_receiver,
                    otherwise: ask.otherwise.as_ref().map(&to_local).transpose()?,
                }
            }
        };
        eqs.push(StoredEq { base: to_local(&base)?, op });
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
    let placeholder = || Aux { base: InferredType::Unknown, op: AuxOp::Reference { hash: false } };
    let names: Vec<u32> = s.eqs.iter().map(|_| engine::adopt_aux(placeholder())).collect();
    let map = |n: u32| n.checked_sub(engine::AUX_BASE).and_then(|i| names.get(i as usize).copied());
    let read = |x: &InferredType| rename(x, &map);
    let args = |a: &StoredArgs| PassedArgs::from_places(a.values.iter().map(read).collect(), &a.gives);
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
            StoredOp::When { class, value } => AuxOp::When { class: class.clone(), value: read(value) },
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
                    StoredQuestion::Stated(re) => Question::Stated(re.clone()),
                    StoredQuestion::HoldsIf(waits) => Question::HoldsIf(waits.clone()),
                    StoredQuestion::HoldsIfAny(waits) => Question::HoldsIfAny(waits.clone()),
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
    Some(term)
}
