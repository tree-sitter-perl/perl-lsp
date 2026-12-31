//! symbols adapter tests, split along the suite's own section seams. Topic
//! files are `*_tests.rs` so the layering walker's test exemption applies;
//! shared parse/index helpers live in `diagnostics_tests`.

use super::*;

pub(super) mod diagnostics_tests;
mod second_names_tests;
mod string_edits_tests;
use diagnostics_tests::{fake_cached, moo_installed_index, parse_analysis};
mod actions_tests;
mod dispatch_tests;
mod chain_tests;
mod exports_tests;
mod openness_tests;
mod lint_tests;
mod argument_needs_tests;
mod callers_tests;
mod ignore_actions_tests;
mod ignore_tests;
mod inlay_tests;
mod declarations_tests;
mod expression_receiver_tests;
mod signature_tests;
mod stand_in_tests;
