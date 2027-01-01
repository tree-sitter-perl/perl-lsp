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

/// A warning where every run dies, and a hint that names the files where only
/// a run that has one of them does: an install may bring another.
/// TODO(maybe-file-types): the checks that rest on a type say nothing there.
pub(super) fn argument_breaks_sub(arguments: &BrokenArguments, out: &mut Findings) {
    for b in arguments.broken.iter().filter(|b| !b.may) {
        let there = named_files(&b.only_in).map_or_else(String::new, |files| format!(" in {files}"));
        let mut say = |message: String| out.with(b.at, message, |f| f.hint_unless(|| b.only_in.is_empty()));
        let Some(how) = used_to_death(b) else {
            say(format!("argument {} is {}, but '{}'{there} takes {}", b.nth, arguments.is(b), b.called, arguments.takes(b)));
            continue;
        };
        say(format!("argument {} is {}, and '{}' dies on it{there}, {how}", b.nth, arguments.is(b), b.called));
    }
}

/// A hint: some of the values the argument may be go on.
pub(super) fn argument_may_break_sub(arguments: &BrokenArguments, out: &mut Findings) {
    for b in arguments.broken.iter().filter(|b| b.may) {
        let Some(how) = used_to_death(b) else { continue };
        out.at(b.at, format!("argument {} may be {}, and '{}' dies on that, {how}", b.nth, arguments.is(b), b.called));
    }
}

/// The use the sub dies on, as a message ends; none where the call itself is
/// refused.
fn used_to_death(b: &crate::index::sub_needs::BrokenNeed) -> Option<String> {
    let (uses, using) = match &b.by {
        ArgumentUse::Reference(needs) => match needs.rep {
            RefRep::Hash => ("uses it as a hash reference".to_string(), "using it as a hash reference".to_string()),
            RefRep::Array => ("uses it as an array reference".to_string(), "using it as an array reference".to_string()),
            RefRep::Code => ("calls it".to_string(), "calling it".to_string()),
        },
        ArgumentUse::Method(name) => (format!("calls '{name}' on it"), format!("calling '{name}' on it")),
        ArgumentUse::Declared(_) => return None,
    };
    Some(match &b.handed_on {
        Some(to) => format!("handing it on to '{to}', which {uses}"),
        None => using,
    })
}

/// `files` as a message names them, by their own names; none for none.
pub(super) fn named_files(files: &[std::sync::Arc<std::path::Path>]) -> Option<String> {
    let name = files.first()?.file_name()?.to_string_lossy();
    Some(match files.len() - 1 {
        0 => name.into_owned(),
        1 => format!("{name} and 1 other file"),
        more => format!("{name} and {more} other files"),
    })
}
