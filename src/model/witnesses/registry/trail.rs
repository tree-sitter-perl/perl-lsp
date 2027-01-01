//! The questions a query has open and the calls it is looking up, kept so
//! that a run asked why a file is slow can say where it is
//! (`util::where_now`).
//!
//! Every frame puts one record here, so a record holds what the frame has at
//! hand and is read, with its neighbours, only when somebody asks. Nothing
//! that types a value reads it.

use super::*;
use crate::model::file_analysis::Binding;
use crate::util::tally;
use crate::util::where_now::{tells, Step, Tells, Told};
use std::cell::RefCell;
use std::hash::BuildHasher;
use std::path::PathBuf;
use std::rc::Rc;

pub(super) struct Trail {
    open: Rc<Open>,
    _told: Told,
}

#[derive(Default)]
struct Open(RefCell<Records>);

#[derive(Default)]
struct Records {
    asked: Vec<Asked>,
    /// The symbols the records name, by where they are declared.
    declared: super::super::QueryMap<(super::super::BagId, SymbolId), Option<Declared>>,
}

struct Declared {
    name: String,
    file: Option<PathBuf>,
}

struct Asked {
    bag: super::super::BagId,
    what: What,
    row: Option<usize>,
}

enum What {
    /// The value of a variable, or of a part of one.
    Variable(SymbolId),
    /// The same for a package's variable.
    Global(String),
    /// What a callable gives back: its declaration,
    Callable(SymbolId),
    /// or its class and name.
    Method(String, String),
    /// A call, on the row it is written on, by its number in the tally.
    Call(u64),
    Other,
}

/// A record on the trail, until drop.
#[must_use]
pub(super) struct Within(Rc<Open>);

impl Drop for Within {
    fn drop(&mut self) {
        if let Ok(mut open) = self.0 .0.try_borrow_mut() {
            open.asked.pop();
        }
    }
}

impl Default for Trail {
    fn default() -> Self {
        let open = Rc::new(Open::default());
        Trail { _told: tells(open.clone()), open }
    }
}

impl Trail {
    /// `q`, which is `key`, is asked.
    pub(super) fn asks(&self, key: &VisitedKey, q: &ReducerQuery) -> Within {
        let (bag, att, point) = (key.0, &key.1, key.4);
        let what = match att {
            WitnessAttachment::Symbol(sid) | WitnessAttachment::SymbolReturnArm(sid) | WitnessAttachment::ReturnArmsUnder { sub: sid, .. } if att.answers_a_return() => What::Callable(*sid),
            WitnessAttachment::Member { owner, name, .. } if att.answers_a_return() => What::Method(owner.clone(), name.clone()),
            WitnessAttachment::Place(place) => match &place.root {
                Binding::Lexical(sid) => What::Variable(*sid),
                Binding::Package(_, name) => What::Global(name.clone()),
                Binding::Receiver(_) | Binding::Arguments(_) => What::Other,
            },
            WitnessAttachment::Variable { name, .. } => What::Global(name.clone()),
            _ => What::Other,
        };
        let row = match att {
            WitnessAttachment::Expr(span) => Some(span.start.row),
            _ => point.map(|p| p.at.row),
        };
        let mut open = self.open.0.borrow_mut();
        if let What::Variable(sid) | What::Callable(sid) = what {
            open.declared.entry((bag, sid)).or_insert_with(|| {
                let ctx = q.context?;
                let symbol = ctx.symbols.get(sid.0 as usize).filter(|s| s.id == sid)?;
                Some(Declared { name: symbol.name.clone(), file: ctx.file.map(Into::into) })
            });
        }
        open.asked.push(Asked { bag, what, row });
        Within(self.open.clone())
    }

    /// The callee of the call at `site`, which is `counted`, is looked up.
    pub(super) fn calls(&self, bag: super::super::BagId, site: Point, counted: &Counted) -> Within {
        // A call another file asks for stands nowhere in this one, and says
        // so with the start of the file.
        let row = (site != Point::new(0, 0)).then_some(site.row);
        self.open.0.borrow_mut().asked.push(Asked { bag, what: What::Call(counted.0), row });
        Within(self.open.clone())
    }
}

/// One ask of a call, counted, by the call's number in the tally: what it
/// takes to answer one ([`Answered`]). Only [`asks`] makes one, and an answer
/// uses it up.
#[must_use]
pub(super) struct Counted(u64);

/// The answer of a call that was counted. What answers calls returns this, so
/// a way to answer one from memory does not compile until it counts it.
#[must_use]
pub(super) struct Answered<T>(Counted, T);

impl Counted {
    pub(super) fn gives<T>(self, answer: T) -> Answered<T> {
        Answered(self, answer)
    }
}

impl<T> Answered<T> {
    pub(super) fn answer(self) -> T {
        self.1
    }

    /// For one who answers the same ask with something made of this.
    pub(super) fn reopened(self) -> (Counted, T) {
        (self.0, self.1)
    }
}

/// `callee` is asked on an object of `class`, whether or not an answer is at
/// hand: asks answered from memory are what grows most in a slow run.
pub(super) fn asks(callee: &Callee, class: Option<&str>) -> Counted {
    let class = match callee {
        Callee::Method { lookup: Lookup::Receiver, .. } | Callee::Construct { lookup: Lookup::Receiver } => class,
        Callee::Method { lookup: Lookup::Named(class), .. } | Callee::Construct { lookup: Lookup::Named(class) } => Some(class.as_str()),
        // The class it finds is above the one it is written in.
        Callee::Method { .. } | Callee::Construct { .. } => None,
        Callee::Package { package, .. } | Callee::Bare { package, .. } => Some(package.as_str()),
        Callee::Function { member_of, .. } => member_of.as_deref(),
        Callee::Value(_) | Callee::Code(_) | Callee::Runs(_) | Callee::Held { .. } | Callee::Overload { .. } => None,
    };
    let name = match callee {
        Callee::Construct { .. } => "a constructor",
        _ => callee.name().unwrap_or("a callable with no name"),
    };
    let key = crate::solver::FixedState.hash_one((name, class));
    tally::count(key, || match class {
        Some(class) => format!("{name} ({class})"),
        None => name.to_string(),
    });
    Counted(key)
}

impl Tells for Open {
    fn steps(&self) -> Option<Vec<Step>> {
        Some(self.0.try_borrow().ok()?.steps(tally::times))
    }

    fn on_itself(&self) -> Option<Option<String>> {
        super::super::solver::engine::on_itself().ok()
    }
}

impl Records {
    /// `times`: how often a call was asked, by its number in the tally.
    fn steps(&self, times: impl Fn(u64) -> Option<u32>) -> Vec<Step> {
        let of = |bag, sid| self.declared.get(&(bag, sid)).and_then(Option::as_ref);
        // Which file a bag is of is on the symbols read in it.
        let file = |bag| self.declared.iter().find(|((b, _), d)| *b == bag && d.as_ref().is_some_and(|d| d.file.is_some())).and_then(|(_, d)| d.as_ref()?.file.clone());
        let mut steps: Vec<Step> = Vec::new();
        // A callable is asked for by several records in a row (its class's
        // member, the declaration, its returns), and then by its call.
        let mut callable: Option<(String, Option<&str>)> = None;
        let named = |(name, class): (String, Option<&str>)| match class {
            Some(class) => format!("{name} ({class})"),
            None => name,
        };
        for a in self.asked.iter().rev() {
            match &a.what {
                What::Callable(sid) => {
                    callable = callable.or_else(|| of(a.bag, *sid).map(|d| (d.name.clone(), None)));
                }
                What::Method(class, name) => {
                    if callable.as_ref().is_none_or(|(_, class)| class.is_none()) {
                        callable = Some((name.clone(), Some(class)));
                    }
                }
                What::Call(key) => {
                    let often = times(*key).map(|n| format!(", asked {}", tally::so_often(n))).unwrap_or_default();
                    if let Some(called) = callable.take() {
                        steps.push(Step { what: Some(format!("the call of {}{often}", named(called))), row: a.row, file: file(a.bag) });
                    }
                }
                What::Variable(sid) => steps.push(Step { what: of(a.bag, *sid).map(|d| d.name.clone()), row: a.row, file: file(a.bag) }),
                What::Global(name) => steps.push(Step { what: Some(name.clone()), row: a.row, file: file(a.bag) }),
                What::Other => steps.push(Step { what: None, row: a.row, file: file(a.bag) }),
            }
        }
        if let Some(asked) = callable {
            steps.push(Step { what: Some(named(asked)), row: None, file: None });
        }
        steps
    }
}

#[cfg(test)]
#[path = "trail_tests.rs"]
mod tests;
