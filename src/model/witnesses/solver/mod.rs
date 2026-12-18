//! The order-free solver: the value lattice (L1-L8; absence and undef as two
//! flags on a value, never a wrapper) and the synchronous rounds that compute
//! the least fixed point of a system of equations over it. Proved order
//! independent in Lean (formalisms, `Full.lean`); the answer of a cyclic group
//! is the same whatever order its cells are evaluated in.
//!
//! `graph` is the lattice and the rounds (a store of cells: constants, joins,
//! reads, writes, guards), `term` the equation terms and their build into
//! cells, `solve` the driver (strongly connected groups, one settle each),
//! `ty` the TYPE spelling a value prints as, which is `InferredType`'s serde
//! form. Design: docs/adr/order-free-solver.md.

pub mod engine;
pub mod graph;
pub mod ir;
pub mod solve;
pub mod stored;
pub mod term;
pub mod ty;

use crate::model::file_analysis::InferredType;

impl ty::Ty {
    /// The TYPE an engine type spells, through its serde form (the lab's
    /// `Ty` reads exactly what `--equiv-dump` writes).
    pub fn of_inferred(t: &InferredType) -> Option<ty::Ty> {
        let v = serde_json::to_value(t).ok()?;
        ty::Ty::parse(&v).ok()
    }

    /// The engine type this TYPE spells; `None` when the engine has no
    /// spelling for it.
    pub fn to_inferred(&self) -> Option<InferredType> {
        self.to_inferred_named(None)
    }

    /// `to_inferred`, each recursion's defs named by `names` (`ty::NameOf`).
    pub fn to_inferred_named(&self, names: Option<ty::NameOf<'_>>) -> Option<InferredType> {
        // The solver's absorbing top is the engine's `Unknown`: both stand
        // for any value, and the engine has no second spelling of it.
        fn engine_top(v: &mut serde_json::Value) {
            match v {
                serde_json::Value::String(s) if s == "Top" => *s = "Unknown".into(),
                serde_json::Value::Array(a) => a.iter_mut().for_each(engine_top),
                serde_json::Value::Object(m) => m.values_mut().for_each(engine_top),
                _ => {}
            }
        }
        let mut v = self.clone().hope_outermost().to_json_named(names);
        engine_top(&mut v);
        serde_json::from_value(v).ok()
    }
}

#[cfg(test)]
mod laws_tests;
#[cfg(test)]
mod fixtures_tests;
#[cfg(test)]
mod join_agreement_tests;
