//! What a bare call returns is what the sub its package has the name from
//! returns, whoever else exports a sub of that name.

use crate::solver::graph::Beside;
use super::*;
use crate::index::module_index::ModuleIndex;
use crate::model::file_analysis::InferredType;
use crate::model::witnesses::ReadPoint;
use crate::util::canonical_path::CanonicalPath;

const E1: (&str, &str) = ("/p/lib/E1.pm", "package E1;\nuse Exporter 'import';\nour @EXPORT = ('foo');\nsub foo { return 1 }\n1;\n");
const E2: (&str, &str) = ("/p/lib/E2.pm", "package E2;\nuse Exporter 'import';\nour @EXPORT = ('foo');\nsub foo { return 'a' }\n1;\n");

/// The type of `$x` at the end of the first of `files`.
pub(super) fn x_in(files: &[(&str, &str)]) -> Option<InferredType> {
    x_by(&ModuleIndex::new_for_test(), files)
}

pub(super) fn x_by(index: &ModuleIndex, files: &[(&str, &str)]) -> Option<InferredType> {
    let read = |(path, source): &(&str, &str)| {
        let mut analysis = parse(source);
        analysis.set_origin(Some(std::path::Path::new(path)));
        analysis
    };
    for file in files {
        index.insert_workspace_for_test(PathBuf::from(file.0), read(file));
    }
    let asker = read(&files[0]);
    let path = CanonicalPath::resolve(files[0].0);
    let scoped = origin_scope(index, &asker, Some(&path));
    let end = tree_sitter::Point { row: files[0].1.lines().count() - 1, column: 0 };
    asker.inferred_type_via_bag_ctx("$x", ReadPoint::position(end), Some(&scoped))
}

#[test]
fn a_call_is_typed_from_the_module_its_file_uses() {
    assert_eq!(x_in(&[("/p/lib/P.pm", "package P;\nuse E2;\nmy $x = foo();\n1;\n"), E1, E2]), Some(InferredType::text("a")));
    assert_eq!(x_in(&[("/p/lib/P.pm", "package P;\nuse E1;\nmy $x = foo();\n1;\n"), E1, E2]), Some(InferredType::Numeric));
    assert_eq!(
        x_in(&[("/p/lib/P.pm", "package P;\nuse E1 ();\nuse E2 'foo';\nmy $x = foo();\n1;\n"), E1, E2]),
        Some(InferredType::text("a")),
    );
}

#[test]
fn the_last_use_of_a_name_wins() {
    assert_eq!(x_in(&[("/p/a.pl", "use E1;\nuse E2;\nmy $x = foo();\n1;\n"), E1, E2]), Some(InferredType::text("a")));
    assert_eq!(x_in(&[("/p/a.pl", "use E2;\nuse E1;\nmy $x = foo();\n1;\n"), E1, E2]), Some(InferredType::Numeric));
}

#[test]
fn a_sub_another_file_of_the_package_declares_is_the_package_s() {
    let more = ("/p/lib/P/More.pm", "package P;\nsub foo { return 'a' }\n1;\n");
    assert_eq!(x_in(&[("/p/lib/P.pm", "package P;\nuse P::More;\nmy $x = foo();\n1;\n"), E1, more]), Some(InferredType::text("a")));
    // Nothing loads `More.pm` beside it, so the sub may be another's.
    let open = InferredType::Open(Box::new(InferredType::text("a")), Beside::Anything);
    assert_eq!(x_in(&[("/p/lib/P.pm", "package P;\nmy $x = foo();\n1;\n"), E1, more]), Some(open));
}

#[test]
fn an_import_another_file_of_the_package_writes_is_the_package_s() {
    let more = ("/p/lib/P/More.pm", "package P;\nuse E2;\n1;\n");
    let call = ("/p/lib/P.pm", "package P;\nmy $x = foo();\n1;\n");
    assert_eq!(x_in(&[call, E1, E2, more]), Some(InferredType::text("a")));
    let both = |uses| ("/p/lib/P/More.pm", uses);
    assert_eq!(x_in(&[call, E1, E2, both("package P;\nuse E1;\nuse E2;\n1;\n")]), Some(InferredType::text("a")));
    assert_eq!(x_in(&[call, E1, E2, both("package P;\nuse E2;\nuse E1;\n1;\n")]), Some(InferredType::Numeric));
}

#[test]
fn a_name_handed_on_is_typed_where_it_is_declared() {
    let on = ("/p/lib/On.pm", "package On;\nuse Exporter 'import';\nuse E2;\nour @EXPORT = ('foo');\n1;\n");
    assert_eq!(x_in(&[("/p/lib/P.pm", "package P;\nuse On;\nmy $x = foo();\n1;\n"), E1, E2, on]), Some(InferredType::text("a")));
}

#[test]
fn a_renamed_import_is_typed_by_its_own_name() {
    let from = ("/p/lib/R.pm", "package R;\nuse Sub::Exporter -setup => { exports => ['foo'] };\nsub foo { return 'a' }\n1;\n");
    let call = ("/p/lib/P.pm", "package P;\nuse R foo => { -as => 'bar' };\nmy $x = bar();\n1;\n");
    assert_eq!(x_in(&[call, E1, from]), Some(InferredType::text("a")));
}
