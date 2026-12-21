//! The engine's names for the solver's recursions (`solver::value::recursion`).

use super::types::EngineKinds;
pub use crate::solver::value::recursion::{asked_unsolved, asked_unsolved_at, close_pass, close_passes, pass_ends, round_begins, round_opaque};
pub use crate::solver::value::{Read, RecName, SlotAt};
pub type Recursion = crate::solver::value::Recursion<EngineKinds>;
pub type DefName = crate::solver::value::DefName<EngineKinds>;
pub type DeclSite = crate::solver::value::DeclSite<EngineKinds>;
pub type Naming = crate::solver::value::recursion::Naming<EngineKinds>;
