//! Layer 2 — the builder. The only tree-sitter CST consumers live
//! here: `builder` produces `FileAnalysis`, everything else is a
//! sanctioned extraction seam (plugins, pod, query packs, reparse).

pub mod builder;
pub mod core_pods;
pub mod cpanfile;
// what a language itself declares, packed as source
#[cfg(feature = "php")]
pub mod builtins;
// Composer's autoload data: php's reader of the dependency map
#[cfg(feature = "php")]
pub mod composer;
// config-variant macro model: guard trail + reachability + join
pub mod cpp_macro_model;
// Compiled unconditionally (symbols.rs consumes the macro-model surface in
// every build); the driver registration is feature-gated, so a perl-only
// build leaves most of the module unreferenced — silence dead-code there
// while keeping the cpp build strict.
#[cfg_attr(not(feature = "cpp"), allow(dead_code))]
pub mod cpp_reparse;
// zero-config toolchain probe: shell out to cc for stdlib
// include roots + predefined macros + resource dir (spike)
pub mod cpp_toolchain;
// where a new import goes
pub mod import_site;
// sentinel re-parse for member-access cursor context
pub mod cursor_positions;
pub mod cursor_sentinel;
// the dependency tier's map: lanes as data, read per language
pub mod dependency_map;
// across-build whole-analysis dump (the L1 equivalence net)
pub mod equiv_dump;
// multi-language serving seam (LanguageDriver keystone)
pub mod language_driver;
// perl's reader of the dependency map (`@INC`)
pub mod inc;
// `perl-lsp: ignore(...)` comments, for every language
pub mod ignore_comments;
pub mod path_spelling;
pub mod plugin;
pub mod pod;
pub mod packs;
pub mod query_cache;
pub mod query_predicates;
pub mod query_run;
#[cfg_attr(not(feature = "pack-langs"), allow(dead_code))]
pub mod query_extract;
// Kept-as-spike: the Perl prototype reparenthesizer that proved the
// pre-extraction reparse seam (whose production form is cpp_reparse).
// the one source-file walk and guarded analyze the indexers share
pub mod source_files;
pub mod syntax_docs;
// python virtual environments: python's reader of the dependency map
#[cfg(feature = "python")]
pub mod venv;
// package-marker directories a workspace walk saw (python's `__init__.py`);
// only a path-named language reads them
#[cfg_attr(not(feature = "python"), allow(dead_code))]
pub mod walk_markers;
