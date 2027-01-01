use super::*;

fn parse(source: &str) -> Tree {
    create_parser().parse(source, None).unwrap()
}

fn build_fa(source: &str) -> FileAnalysis {
    let tree = parse(source);
    build(&tree, source.as_bytes())
}

/// `{}` — a closed shape with no keys yet.
fn empty_hash_shape() -> InferredType {
    InferredType::HashWithKeys { keys: SharedKeys::new(Vec::new()), rest: None, form: crate::model::file_analysis::ListForm::Ref, made: true }
}

/// `[]`: the empty list.
fn empty_list_shape() -> InferredType {
    InferredType::Sequence(crate::model::file_analysis::Seq::new(Vec::new(), Vec::new(), crate::model::file_analysis::ListForm::Ref, true))
}

/// A reference to a list of any length the code made, each value `of`.
pub(super) fn made_list_of(of: InferredType) -> InferredType {
    use crate::model::file_analysis::{Held, ListForm, Seq};
    InferredType::Sequence(Seq::new(Vec::new(), vec![Held::new(of)], ListForm::Ref, true))
}

/// A hash the code made, after it was handed on: any key may have been written.
fn escaped_empty_hash_shape() -> InferredType {
    InferredType::HashWithKeys { keys: SharedKeys::new(Vec::new()), rest: Some(crate::model::file_analysis::KeyRest::unknown()), form: crate::model::file_analysis::ListForm::Ref, made: true }
}

mod key_names_tests;
mod core_tests;
mod invoke_tests;
mod named_accessor_tests;
mod sub_needs_tests;
mod refs_types_tests;
mod queries_recovery_tests;
mod inheritance_tests;
mod class_names_tests;
mod frameworks_tests;
mod plugins_mojo_tests;
mod plugins_queries_tests;
mod plugins_more_tests;
mod synthetic_isa_tests;
mod exports_runtime_tests;
mod file_loads_tests;
mod globs_accessors_tests;
mod slices_tests;
mod slot_guard_tests;
mod slots_hashkeys_tests;
mod assignment_ops_tests;
mod paren_spelling_tests;
mod comment_trivia_tests;
mod const_fold_tests;
mod union_tests;
mod exact_class_tests;
mod alias_groups_tests;
mod eval_returns_tests;
mod rails_tests;
mod runs_now_tests;
mod shared_end_tests;
mod signature_defaults_tests;
mod list_reads_tests;
mod operators_tests;
mod outside_text_tests;
mod pass_scope_tests;
mod list_operations_tests;
mod effect_gate_tests;
mod try_arms_tests;
mod declarations_tests;
mod args_count_tests;
mod args_front_tests;
mod comes_round_tests;
mod arity_guards_tests;
mod length_tests;
mod lookup_tests;
mod text_tests;

#[path = "../narrowing_tests.rs"]
mod narrowing;

#[path = "../pattern_dispatch_tests.rs"]
mod pattern_dispatch;

/// A range-restricted fragment parse (the `s///e` replacements) must not
/// leave its included ranges on the reused parser for the next caller.
#[test]
fn the_reused_fragment_parser_drops_included_ranges() {
    let src = b"my $x = 1; my $y = 2;";
    let range = tree_sitter::Range {
        start_byte: 0,
        end_byte: 10,
        start_point: tree_sitter::Point::new(0, 0),
        end_point: tree_sitter::Point::new(0, 10),
    };
    let restricted = super::with_fragment_parser(|p| {
        p.set_included_ranges(&[range]).unwrap();
        p.parse(src, None).unwrap()
    });
    assert_eq!(restricted.root_node().end_byte(), 10);
    let whole = super::with_fragment_parser(|p| p.parse(src, None).unwrap());
    assert_eq!(whole.root_node().end_byte(), src.len());
}
