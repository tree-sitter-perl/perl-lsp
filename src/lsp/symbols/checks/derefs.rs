//! The checks on a deref: is its value undef there, and does the deref take
//! what is left of it (`docs/adr/narrowing-diagnostics.md`).
//!
//! An element deref of undef makes the element, so only a method or a code
//! call dies on it. A guard above (`defined`, `blessed`) has already taken the
//! undef out of the type, so whatever is still undef here is unguarded.

use super::inputs::{Deref, Derefs};
use super::Findings;
use crate::model::file_analysis::{HopedRead, UndefAtDeref, UseVerdict};

pub(super) fn undef(derefs: &Derefs, out: &mut Findings) {
    for d in derefs.iter().filter(|d| d.undef == Some(UndefAtDeref::Is)) {
        out.at(d.span, format!("'{}' is undef here; {} on it dies at runtime", d.receiver, d.access));
    }
}

pub(super) fn optional(derefs: &Derefs, out: &mut Findings) {
    for d in derefs.iter().filter(|d| d.undef == Some(UndefAtDeref::MayBe)) {
        guardable(&d, format!("may be undef here; {} on it could die", d.access), out);
    }
}

pub(super) fn unchecked_index(derefs: &Derefs, out: &mut Findings) {
    unproven(derefs, HopedRead::Index, "an index the list may not reach", out);
}

pub(super) fn unchecked_key(derefs: &Derefs, out: &mut Findings) {
    unproven(derefs, HopedRead::Key, "a key the hash may lack", out);
}

fn unproven(derefs: &Derefs, read: HopedRead, at: &str, out: &mut Findings) {
    for d in derefs.iter().filter(|d| d.undef == Some(UndefAtDeref::Unproven(read))) {
        guardable(&d, format!("was read at {at}, so it may be undef; {} on it could die", d.access), out);
    }
}

/// The quick fix reads the receiver back to write `return unless defined $r;`.
fn guardable(d: &Deref, says: String, out: &mut Findings) {
    let data = serde_json::json!({ "receiver": d.receiver });
    out.with(d.span, format!("'{}' {says} — guard with `defined`", d.receiver), |f| f.with_data(data));
}

pub(super) fn shape_mismatch(derefs: &Derefs, out: &mut Findings) {
    for d in derefs.iter().filter(|d| matches!(d.takes, UseVerdict::Dies(_))) {
        out.at(d.span, format!("'{}' is {} here; {} dies at runtime", d.receiver, d.dies_on(), d.access));
    }
}

pub(super) fn may_die(derefs: &Derefs, out: &mut Findings) {
    for d in derefs.iter().filter(|d| matches!(d.takes, UseVerdict::MayDie(_))) {
        out.at(d.span, format!("'{}' may be {} here; {} dies on that path", d.receiver, d.dies_on(), d.access));
    }
}

pub(super) fn never_runs(derefs: &Derefs, out: &mut Findings) {
    for d in derefs.iter().filter(|d| *d.takes == UseVerdict::NeverRuns) {
        out.with(d.span, format!("this branch never runs: no value of '{}' reaches here", d.receiver), |f| f.unnecessary());
    }
}
