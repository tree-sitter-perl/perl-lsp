//! The order-free solver: the value lattice (L1-L8; absence and undef as two
//! flags on a value, never a wrapper) and the synchronous rounds that compute
//! the least fixed point of a system of equations over it. Proved order
//! independent in Lean (formalisms, `Full.lean`); the answer of a cyclic group
//! is the same whatever order its cells are evaluated in.
//!
//! `graph` is the lattice and the rounds (a store of cells: constants, joins,
//! reads, writes, guards), `term` the equation terms and their build into
//! cells, `solve` the driver (strongly connected groups, one settle each),
//! `ty` the TYPE spelling a value prints as, `ir` the lab document runner.
//! Design: docs/adr/order-free-solver.md.
//!
//! A layer of its own, below the model: it names nothing above it
//! (`layering_tests::solver_layer_names_only_util`). What it needs of the
//! engine it asks through `graph::EngineRules`, which the model implements
//! and every solve is handed (`graph::SolveConfig::new`).

pub mod graph;
pub mod ir;
pub mod order;
pub mod solve;
pub mod term;
pub mod ty;

#[cfg(test)]
mod laws_tests;
