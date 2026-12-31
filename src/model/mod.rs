//! Layer 0 — the data model. `FileAnalysis` is the single source of
//! truth; nothing here imports tree-sitter beyond `Point` or any upper
//! layer (enforced by `layering_tests`).

pub mod arg_slot;
pub mod builtins;
pub mod checks;
pub mod class_names;
pub mod conventions;
pub mod file_analysis;
pub mod graph;
pub mod limits;
pub mod roots;
pub mod surface;
pub mod witnesses;
