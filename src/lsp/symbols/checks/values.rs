//! The checks on what a value is where it is tested, read by key or passed.

use super::inputs::{BrokenArguments, ClassTests, Dispatches, Guards, KeyReads, PairLists};
use super::Findings;
use crate::model::file_analysis::{ArgumentUse, GuardVerdict, ListValues};
use crate::model::witnesses::RefRep;

/// Off by default: a class made at run time is not seen as declared.
pub(super) fn misspelled_class(tests: &ClassTests, out: &mut Findings) {
    for t in &tests.0 {
        out.at(t.span, format!("no class is named '{}'; did you mean '{}'?", t.name, t.near.join("' or '")));
    }
}

pub(super) fn redundant_guard(guards: &Guards, out: &mut Findings) {
    for (span, fact) in guards.that_are(GuardVerdict::AlwaysTrue) {
        out.at(span, format!("{fact}; this guard is redundant"));
    }
}

pub(super) fn contradictory_guard(guards: &Guards, out: &mut Findings) {
    for (span, fact) in guards.that_are(GuardVerdict::AlwaysFalse) {
        out.at(span, format!("{fact}; this guard can never pass"));
    }
}

/// For whoever writes a plugin: a verb on a receiver we can't type may or may
/// not dispatch. A receiver that settles it says nothing.
pub(super) fn unresolved_dispatch(dispatches: &Dispatches, out: &mut Findings) {
    for d in &dispatches.0 {
        out.at(d.call_span, format!("dispatch verb '{}' fired on an untyped receiver; can't confirm it dispatches into {}", d.dispatcher, d.gate));
    }
}

/// `docs/adr/structural-shapes.md` says when a shape's keys are all known.
pub(super) fn unknown_hash_key(reads: &KeyReads, out: &mut Findings) {
    for read in &reads.0 {
        let mut known: Vec<&str> = read.known_keys.iter().map(String::as_str).take(5).collect();
        if read.known_keys.len() > 5 {
            known.push("...");
        }
        let keys = match &known[..] {
            [] => "no keys".to_string(),
            known => format!("keys: {}", known.join(", ")),
        };
        let shape = match &read.spelling {
            Some(base) => format!("{base}'s"),
            None => "this expression's".to_string(),
        };
        out.at(read.span, format!("key '{}' is not in {shape} literal shape ({keys})", read.key));
    }
}

/// The code reads one way and runs another: a key it passes lands as a value.
pub(super) fn list_in_pairs(lists: &PairLists, out: &mut Findings) {
    for m in &lists.0 {
        let gives = match m.values {
            ListValues::Exactly(1) => "one value".to_string(),
            ListValues::Exactly(n) => format!("{n} values"),
            ListValues::Even => "a hash's pairs".to_string(),
            ListValues::Any => "a list".to_string(),
        };
        out.at(m.span, format!("misleading: this call gives {gives} here, not one, so `{}` and the pairs after it are misread", m.key));
    }
}

pub(super) fn argument_breaks_sub(arguments: &BrokenArguments, out: &mut Findings) {
    for b in &arguments.broken {
        let (uses, using) = match &b.by {
            ArgumentUse::Reference(needs) => match needs.rep {
                RefRep::Hash => ("uses it as a hash reference".to_string(), "using it as a hash reference".to_string()),
                RefRep::Array => ("uses it as an array reference".to_string(), "using it as an array reference".to_string()),
                RefRep::Code => ("calls it".to_string(), "calling it".to_string()),
            },
            ArgumentUse::Method(name) => (format!("calls '{name}' on it"), format!("calling '{name}' on it")),
            ArgumentUse::Declared(_) => {
                out.at(b.at, format!("argument {} is {}, but '{}' takes {}", b.nth, arguments.is(b), b.called, arguments.takes(b)));
                continue;
            }
        };
        let how = match &b.handed_on {
            Some(to) => format!("handing it on to '{to}', which {uses}"),
            None => using,
        };
        out.at(b.at, format!("argument {} is {}, and '{}' dies on it, {how}", b.nth, arguments.is(b), b.called));
    }
}
