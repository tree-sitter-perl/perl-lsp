//! The calls a file makes, by the name each writes, kept in the store beside
//! the file's names (`docs/adr/callers-types.md`): who calls `find` is one
//! indexed read, and no caller's file is opened to answer it. Syntax facts
//! alone. Which sub a call runs, and what its arguments are, a reader asks
//! with the index.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use super::*;
use crate::model::witnesses::{CallArg, Callee as Called, ListEntry, Lookup, WitnessAttachment, WitnessPayload};

/// One call, as its file writes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSite {
    pub runs: CallRuns,
    /// Where each argument is written, in order, as far as their places are
    /// known: past a list (`f(@xs, $y)`) none is.
    pub args: Box<[SiteArg]>,
}

/// The sub a call runs, as far as its site says it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CallRuns {
    /// A sub this file declares.
    Here { package: Box<str>, name: Box<str> },
    /// A sub its package is written with (`Foo::bar(1)`).
    Written { package: Box<str>, name: Box<str> },
    /// A bare name this file declares no sub for, written in `package`.
    Bare { package: Box<str>, name: Box<str> },
    /// A method looked up from a class the site names (`Foo->m`).
    From { class: Box<str>, name: Box<str> },
    /// A method looked up above `class` (`$self->SUPER::m`).
    Above { class: Box<str>, name: Box<str> },
    /// A method of the value written at `on`.
    On { on: Span, name: Box<str> },
}

/// Where one argument is written, and what its syntax gives there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteArg {
    pub at: Span,
    pub gives: EntryGives,
}

impl CallSite {
    /// How many places of `@_` it is known to fill, or to try to.
    pub fn places(&self) -> usize {
        self.args.len() + usize::from(self.runs.passes_a_receiver())
    }
}

impl CallRuns {
    /// Whether the callee finds an object ahead of the written arguments.
    pub fn passes_a_receiver(&self) -> bool {
        matches!(self, CallRuns::From { .. } | CallRuns::Above { .. } | CallRuns::On { .. })
    }
}

impl FileAnalysis {
    /// Every call of a named sub or method this file makes, by the name.
    /// None in a language whose calls fill declared parameters and not one
    /// argument list.
    pub fn call_sites(&self) -> BTreeMap<String, Vec<CallSite>> {
        let mut out: BTreeMap<String, Vec<CallSite>> = BTreeMap::new();
        if self.names().receiver != ReceiverParam::First {
            return out;
        }
        // One call is stated at its ref and at its expression.
        let mut seen: HashSet<Span> = HashSet::new();
        for w in self.witnesses.all() {
            let WitnessPayload::Invoke { callee, receiver, args, .. } = &w.payload else { continue };
            let Some((name, runs)) = self.call_runs(callee, receiver.as_ref()) else { continue };
            if seen.insert(w.span) {
                let args = args.iter().flatten().map_while(|a| match a {
                    CallArg::One(WitnessAttachment::Expr(at)) => Some(SiteArg { at: *at, gives: EntryGives::One }),
                    CallArg::MayGiveList(ListEntry { value: WitnessAttachment::Expr(at), gives }) => Some(SiteArg { at: *at, gives: *gives }),
                    _ => None,
                });
                out.entry(name.to_string()).or_default().push(CallSite { runs, args: args.collect() });
            }
        }
        out
    }

    fn call_runs<'c>(&'c self, callee: &'c Called, receiver: Option<&WitnessAttachment>) -> Option<(&'c str, CallRuns)> {
        let of = |name: &'c str, runs: &dyn Fn(Box<str>) -> CallRuns| {
            let leaf = split_qualified(name, self.names()).1;
            Some((leaf, runs(leaf.into())))
        };
        match callee {
            Called::Function { local: Some(sub), .. } => {
                let sub = self.symbol(*sub);
                let package = sub.package.as_deref()?;
                of(&sub.name, &|name| CallRuns::Here { package: package.into(), name })
            }
            Called::Package { package, name, .. } => of(name, &|name| CallRuns::Written { package: package.as_str().into(), name }),
            Called::Bare { package, name } => of(name, &|name| CallRuns::Bare { package: package.as_str().into(), name }),
            Called::Method { name, lookup, .. } => match (lookup, receiver) {
                (Lookup::Named(class), _) => of(name, &|name| CallRuns::From { class: class.as_str().into(), name }),
                (Lookup::Super { writer }, _) => of(name, &|name| CallRuns::Above { class: writer.as_str().into(), name }),
                (Lookup::Receiver, Some(WitnessAttachment::Expr(on))) => of(name, &|name| CallRuns::On { on: *on, name }),
                _ => None,
            },
            _ => None,
        }
    }
}
