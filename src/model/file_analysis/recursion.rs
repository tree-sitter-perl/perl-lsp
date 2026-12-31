//! The engine's names for the solver's recursions (`solver::value::recursion`).

use super::types::EngineKinds;
pub use crate::solver::value::recursion::{asked_unsolved_at, close_pass, close_passes, pass_begins, pass_ends, pass_opaque};
pub use crate::solver::value::RecName;
pub type Recursion = crate::solver::value::Recursion<EngineKinds>;
pub type DefName = crate::solver::value::DefName<EngineKinds>;
pub type GoesBy = crate::solver::value::named::GoesBy<EngineKinds>;
pub type DeclSite = crate::solver::value::DeclSite<EngineKinds>;
pub type Naming = crate::solver::value::recursion::Naming<EngineKinds>;
