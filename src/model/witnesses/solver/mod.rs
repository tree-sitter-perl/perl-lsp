//! The engine's side of the solver (`crate::solver`): the systems the
//! registry sets aside and hands it (`engine`), the stored equations
//! dependencies answer with (`stored`), a digest of all a file answers
//! (`equations`), and the one readback from its
//! answers to the engine's types.

pub mod engine;
pub mod equations;
pub mod listed;
pub mod stored;

use crate::model::file_analysis::InferredType;
use crate::solver::ty;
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

    /// `to_inferred`, each recursion's defs named by `names`: the one
    /// readback (`InferredType::from_solver`), absence and the top spelled
    /// as the engine spells them.
    pub fn to_inferred_named(&self, names: Option<crate::model::file_analysis::DefNameOf<'_>>) -> Option<InferredType> {
        let t = self.clone().hope_outermost().engine_top();
        InferredType::from_solver(&t, names)
    }
}

#[cfg(test)]
mod fixtures_tests;
