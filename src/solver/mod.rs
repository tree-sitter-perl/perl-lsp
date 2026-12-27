//! The order-free solver: the value lattice (L1-L8; absence and undef as two
//! flags on a value, never a wrapper) and the synchronous rounds that compute
//! the least fixed point of a system of equations over it. Proved order
//! independent in Lean (formalisms, `Full.lean`); the answer of a cyclic group
//! is the same whatever order its cells are evaluated in.
//!
//! `graph` is the lattice and the rounds (a store of cells: constants, joins,
//! reads, writes, guards), `term` the equation terms and their build into
//! cells, `solve` the driver (strongly connected groups, one settle each),
//! `arms` the one form a value's arms are held in, `ty` the TYPE spelling a value prints as,
//! `ir` the lab document runner (the tests' own),
//! `order` the class order a join consults, `shared` the list a value's
//! parts are held in.
//! Design: docs/adr/order-free-solver.md.
//!
//! A layer of its own, below the model: it names nothing above it
//! (`layering_tests::solver_layer_names_only_util`). What it needs of the
//! engine it asks through `graph::EngineRules`, which the model implements
//! and every solve is handed (`graph::SolveConfig::new`).

pub mod arms;
mod classes;
pub mod graph;
mod mix;
#[cfg(test)]
pub mod ir;
pub mod object;
pub mod order;
pub mod keyed;
pub mod shared;
pub mod value;
pub mod solve;
pub mod term;
pub mod ty;

/// The solver's hasher, for a query's own tables: seeded the same in every
/// process, so a table whose order reaches the work a query does walks it
/// the same way every run and a budget cuts the same query in the same
/// place (`util::query_budget`). The fold memo keys attachments by it too:
/// it lives for one memo scope under its byte cap, so a collision a source
/// file aims at slows that scope's lookups, not the bag's.
#[derive(Clone, Copy, Default)]
pub(crate) struct FixedState;

/// Named here, never `AHasher::default()`: with ahash's `runtime-rng`
/// feature on (it is, by default) that draws its keys at random once per
/// process.
static FIXED: ahash::RandomState = ahash::RandomState::with_seeds(
    0x243f_6a88_85a3_08d3,
    0x1319_8a2e_0370_7344,
    0xa409_3822_299f_31d0,
    0x082e_fa98_ec4e_6c89,
);

impl std::hash::BuildHasher for FixedState {
    type Hasher = ahash::AHasher;

    fn build_hasher(&self) -> ahash::AHasher {
        FIXED.build_hasher()
    }
}

/// The solver's tables, in the one hasher whose order a run repeats.
pub(crate) type HashMap<K, V> = std::collections::HashMap<K, V, FixedState>;
pub(crate) type HashSet<K> = std::collections::HashSet<K, FixedState>;

#[cfg(test)]
mod fixed_state_tests;
#[cfg(test)]
mod keyed_tests;
#[cfg(test)]
mod laws_tests;
