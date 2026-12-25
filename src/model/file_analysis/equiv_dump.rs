//! The canonical whole-analysis projection: what "this change altered no
//! output" is checked against.
//!
//! Two readers share it, so they cannot disagree about what counts as a
//! difference: a test that compares two builds of one input, and the
//! across-build dump (`PERL_LSP_EQUIV_DUMP_DIR`,
//! `--equiv-dump`), which compares a base binary against a head binary over
//! every input either sees.
//!
//! It is the serde projection, not bincode bytes: `serde_json` renders every
//! map through a `BTreeMap`, so `HashMap` iteration order cannot manufacture a
//! difference, while sequence order (emission order) is kept exactly. Lists
//! that hold the same are written alike (`by_value`), so neither can which of
//! them share one allocation.

use std::sync::OnceLock;

use serde_json::Value;

use super::FileAnalysis;
use crate::solver::shared::shared_walk::by_value;
use crate::model::witnesses::{ReducedValue, ReducerQuery, ReducerRegistry};

/// `HashSet` fields reachable from `FileAnalysis`. They serialize as arrays in
/// iteration order, which differs between any two builds (each set gets its
/// own `RandomState`), so they are sorted before a compare; every OTHER array
/// keeps its order, because sequence order is part of what is checked.
///
/// Listed by name rather than detected: once serialized, an array of scalars is
/// indistinguishable from a set, and for some (`package_parents` values carry
/// MRO) order is meaning. A new `HashSet` field (or any field serialized in
/// a process-dependent order) belongs here, with a written case in
/// `build::equiv_dump::tests::canonical_dump_survives_a_rehash`.
const SET_FIELDS: &[&str] = &[
    "column_keyed_verbs",
    "export_lookup",
    // A `ClosureList` is a set of paths in global intern-id order, which is
    // the order a process happened to intern them in.
    "include_closure",
    "reassigned_vars",
];

/// Sort the arrays named in [`SET_FIELDS`], everywhere they appear.
fn canonicalize_sets(v: &mut Value) {
    match v {
        Value::Object(map) => {
            for (k, child) in map.iter_mut() {
                if SET_FIELDS.contains(&k.as_str()) {
                    if let Value::Array(items) = child {
                        items.sort_by_cached_key(|i| i.to_string());
                        continue;
                    }
                }
                canonicalize_sets(child);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(canonicalize_sets),
        _ => {}
    }
}

impl FileAnalysis {
    /// Every serialized fact of the analysis, hash order removed.
    pub fn canonical_value(&self) -> Value {
        let mut v = by_value(|| serde_json::to_value(self)).expect("FileAnalysis serializes");
        canonicalize_sets(&mut v);
        v
    }

    /// [`canonical_value`](Self::canonical_value) plus the registry's answer
    /// for every attachment the bag holds, in attachment order.
    ///
    /// The answers are what make a reducer refactor checkable: it leaves the
    /// witnesses alone and changes only what they fold to. Each is asked
    /// context-free in the cross-file sense (no index) and with no point, so it
    /// is a function of this analysis alone. They are asked as one pass, as
    /// every production sweep over a file asks: a dump that shares nothing
    /// between its queries measures a cost no editor pays.
    ///
    /// `PERL_LSP_EQUIV_ASK_ORDER=reverse` asks them last first and writes
    /// them in the same order as ever, so a forward dump and a reverse dump
    /// differ exactly where an answer depends on which question came first.
    /// The nightly order-freedom sweep (`scripts/equiv/sweep.sh`) sets it.
    pub fn equivalence_dump(&self) -> Value {
        let answers = self.registry_answers(asks_in_reverse());
        serde_json::json!({ "analysis": self.canonical_value(), "answers": answers })
    }

    /// The registry's answer for every attachment the bag holds, in
    /// attachment order whichever end they were asked from.
    pub(super) fn registry_answers(&self, reverse: bool) -> Vec<Value> {
        let _pass = self.query_pass(None);
        let reg = ReducerRegistry::with_defaults();
        let ctx = self.bag_context(None);
        let mut atts: Vec<_> = self.witnesses.attachments().collect();
        atts.sort();
        if reverse {
            atts.reverse();
        }
        let mut answers: Vec<Value> = atts
            .into_iter()
            .map(|att| {
                let q = ReducerQuery::new(att, Some(&ctx));
                let answer = match reg.query(&self.witnesses, &q) {
                    ReducedValue::Type(t) => by_value(|| serde_json::json!({ "type": t })),
                    ReducedValue::Effects(e) => serde_json::json!({ "ends": e.bits() }),
                    ReducedValue::None => Value::Null,
                };
                serde_json::json!([att, answer])
            })
            .collect();
        if reverse {
            answers.reverse();
        }
        answers
    }
}

fn asks_in_reverse() -> bool {
    static REVERSE: OnceLock<bool> = OnceLock::new();
    *REVERSE.get_or_init(|| crate::util::settings::TestNet::EquivAskOrder.is("reverse"))
}
