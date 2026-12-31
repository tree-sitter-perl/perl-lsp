//! What code outside the solver asks of a value, or states one with, in
//! place of matching its variants. One file per kind of asker.

pub mod left_out;
pub mod named_callables;
pub mod receivers;
pub mod stated;
pub mod verdicts;
