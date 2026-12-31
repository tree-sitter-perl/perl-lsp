//! The calls a file makes, by the name each writes, kept in the store beside
//! the file's names (`docs/adr/callers-types.md`): who calls `find` is one
//! indexed read, and no caller's file is opened to answer it. Syntax facts
//! alone. Which sub a call runs, and what its arguments are, a reader asks
//! with the index.
//!
//! Every form of call is named here (`FileAnalysis::counted`), and one that no
//! row answers says why (`Uncounted`). A new form of `Callee` or of argument
//! doesn't compile until it is one or the other.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use super::*;
use crate::model::witnesses::{CallArg, Callee as Called, ListEntry, Lookup, Witness, WitnessAttachment, WitnessPayload};

/// One call, as its file writes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSite {
    pub runs: CallRuns,
    /// Where each argument is written, in order, as far as their places are
    /// known: past a list (`f(@xs, $y)`) none is.
    pub args: Box<[SiteArg]>,
    /// Where the call is written, when the sub it is written in hands its own
    /// `@_` on past `args` (`&show;`, `goto &show`).
    pub hands_on: Option<Span>,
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
    /// No call: the file takes the sub as a value (`\\&show`), so what runs
    /// it there or passes it on is found by reading the file whole.
    Taken { package: Box<str>, name: Box<str> },
    /// The handler registered as `name` (`$app->emit(ready => 1)`): whose
    /// handler, and what it is passed, the file read whole says.
    Dispatched { name: Box<str> },
}

/// One call, by what says which sub it runs.
pub enum Counted<'c> {
    /// Its name does, with where it is looked up from.
    ByName(&'c str, CallRuns),
    /// The value at the attachment does (`$cb->(1)`), with the receiver it is
    /// passed first (`$obj->$cb(1)`).
    ByValue(&'c WitnessAttachment, Option<&'c WitnessAttachment>),
    /// The class `lookup` finds does, by its constructor, in a language where
    /// that has a name of its own.
    Constructs(&'c Lookup),
    Uncounted(Uncounted),
}

/// Why a call says nothing of what a sub is passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Uncounted {
    /// It runs a plugin's own code, which is no sub of the project.
    PluginsCode,
    /// The build states it to say what one sub returns by another it runs
    /// (a helper by its callback); its own calls are counted.
    Stands,
    /// Nothing the index can ask is written where the object is.
    UnwrittenReceiver,
    /// The sub called is declared in no package.
    NoPackage,
    /// An operator's class picks the sub: `TODO(operator-callers)`.
    Overload,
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

/// The arguments `args` writes, as far as their places are known, and whether
/// the caller's own `@_` comes next.
pub(super) fn site_args(args: &[CallArg]) -> (Vec<SiteArg>, bool) {
    let mut out = Vec::new();
    for arg in args {
        match arg {
            CallArg::One(WitnessAttachment::Expr(at)) => out.push(SiteArg { at: *at, gives: EntryGives::One }),
            CallArg::MayGiveList(ListEntry { value: WitnessAttachment::Expr(at), gives }) => out.push(SiteArg { at: *at, gives: *gives }),
            CallArg::Window { .. } => return (out, true),
            // How many places a list fills is not written. A value the build
            // made up stands at no place a file could be asked about.
            CallArg::Spread(_) | CallArg::Unpack { .. } | CallArg::Named { .. } | CallArg::One(_) | CallArg::MayGiveList(_) => break,
        }
    }
    (out, false)
}

impl FileAnalysis {
    /// Every call of a named sub or method this file makes, by the name, and
    /// every sub it takes as a value. None in a language whose calls fill
    /// declared parameters and not one argument list.
    pub fn call_sites(&self) -> BTreeMap<String, Vec<CallSite>> {
        let mut out: BTreeMap<String, Vec<CallSite>> = BTreeMap::new();
        if self.names().receiver != ReceiverParam::First {
            return out;
        }
        for (r, _) in self.handler_regions() {
            let sites = out.entry(r.target_name.clone()).or_default();
            if sites.is_empty() {
                sites.push(CallSite { runs: CallRuns::Dispatched { name: r.target_name.as_str().into() }, args: Box::default(), hands_on: None });
            }
        }
        // One call is stated at its ref and at its expression.
        let mut seen: HashSet<Span> = HashSet::new();
        let mut taken: HashSet<(String, String)> = HashSet::new();
        for w in self.witnesses.all() {
            let takes = match &w.payload {
                WitnessPayload::InferredType(t) => t.handed_on().held_callable(),
                _ => None,
            };
            if let Some(HeldCallable::Named { package, name }) = takes {
                if taken.insert((package.to_string(), name.to_string())) {
                    let runs = CallRuns::Taken { package: package.into(), name: name.into() };
                    out.entry(name.to_string()).or_default().push(CallSite { runs, args: Box::default(), hands_on: None });
                }
            }
            let Some((Counted::ByName(name, runs), args)) = self.counted(w) else { continue };
            if seen.insert(w.span) {
                let (args, hands_on) = site_args(args);
                out.entry(name.to_string()).or_default().push(CallSite { runs, args: args.into(), hands_on: hands_on.then_some(w.span) });
            }
        }
        out
    }

    /// The call `w` states, and what it writes to be passed; `None` where it
    /// states none.
    pub fn counted<'c>(&'c self, w: &'c Witness) -> Option<(Counted<'c>, &'c [CallArg])> {
        let WitnessPayload::Invoke { callee, receiver, args, .. } = &w.payload else { return None };
        Some((self.counted_as(callee, receiver.as_ref()), args.as_deref().unwrap_or_default()))
    }

    fn counted_as<'c>(&'c self, callee: &'c Called, receiver: Option<&'c WitnessAttachment>) -> Counted<'c> {
        let of = |name: &'c str, runs: &dyn Fn(Box<str>) -> CallRuns| {
            let leaf = split_qualified(name, self.names()).1;
            Counted::ByName(leaf, runs(leaf.into()))
        };
        match callee {
            Called::Function { local: Some(sub), .. } => {
                let sub = self.symbol(*sub);
                match sub.package.as_deref() {
                    Some(package) => of(&sub.name, &|name| CallRuns::Here { package: package.into(), name }),
                    None => Counted::Uncounted(Uncounted::NoPackage),
                }
            }
            // Only a language that states no package of a call leaves both out.
            Called::Function { local: None, .. } => Counted::Uncounted(Uncounted::NoPackage),
            Called::Package { package, name, .. } => of(name, &|name| CallRuns::Written { package: package.as_str().into(), name }),
            Called::Bare { package, name } => of(name, &|name| CallRuns::Bare { package: package.as_str().into(), name }),
            Called::Method { name, lookup, .. } => match (lookup, receiver) {
                (Lookup::Named(class), _) => of(name, &|name| CallRuns::From { class: class.as_str().into(), name }),
                // `next::method` runs a sibling's only below a class of two
                // parents (`Lookup::Next`).
                (Lookup::Super { writer } | Lookup::Next { writer }, _) => of(name, &|name| CallRuns::Above { class: writer.as_str().into(), name }),
                (Lookup::Receiver, Some(WitnessAttachment::Expr(on))) => of(name, &|name| CallRuns::On { on: *on, name }),
                (Lookup::Receiver, _) => Counted::Uncounted(Uncounted::UnwrittenReceiver),
            },
            Called::Value(held) => Counted::ByValue(held, None),
            Called::Held { method, .. } => match receiver {
                Some(on) => Counted::ByValue(method, Some(on)),
                None => Counted::Uncounted(Uncounted::UnwrittenReceiver),
            },
            Called::Runs(_) => Counted::Uncounted(Uncounted::Stands),
            Called::Construct { lookup } => Counted::Constructs(lookup),
            Called::Code(_) => Counted::Uncounted(Uncounted::PluginsCode),
            Called::Overload { .. } => Counted::Uncounted(Uncounted::Overload),
        }
    }
}
