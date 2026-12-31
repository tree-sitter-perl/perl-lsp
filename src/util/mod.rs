//! Neutral leaf tier: std-only process instrumentation and primitives,
//! importable from every layer. `layering_tests::util_tier_is_std_only`
//! enforces the charter — a util file referencing any crate path fails the
//! walk, so this directory cannot become a laundering hole between layers.

pub mod ghost_stats;
pub mod cache_epochs;
pub mod canonical_path;
pub mod hold;
pub mod json_sink;
#[cfg(test)]
mod nextest_only;
pub mod qual_dump;
pub mod settings;
pub mod slow_files;
pub mod stack;
pub mod query_budget;
#[cfg(all(target_os = "wasi", target_feature = "atomics"))]
mod shared_memory_refresh;
pub mod tally;
pub mod text;
pub mod timings;
pub mod watchdog;
pub mod where_now;
