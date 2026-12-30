//! The engine's side of the solver (`crate::solver`): the systems the
//! registry sets aside and hands it (`engine`), the stored equations
//! dependencies answer with (`stored`) and a digest of all a file answers
//! (`equations`).

pub mod engine;
pub mod equations;
pub mod listed;
mod reach;
pub mod stored;

#[cfg(test)]
mod fixtures_tests;
