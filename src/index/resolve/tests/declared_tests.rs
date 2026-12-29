//! A name lands on the sub it runs, whichever file of its package and
//! whichever package of the file declare it.

use super::*;
use crate::index::module_index::ModuleIndex;
use crate::util::canonical_path::CanonicalPath;

const TWO: (&str, &str) = ("/p/lib/Two.pm", "package Two;\nsub make { my ($class, $first) = @_ }\npackage Two::Inner;\nsub make { my ($class, $inner) = @_ }\n1;\n");
const EXP: (&str, &str) = (
    "/p/lib/Exp.pm",
    "package Exp::Private;\nsub run { my ($private) = @_ }\npackage Exp;\nuse Exporter 'import';\nour @EXPORT_OK = qw(run);\nsub run { my ($public) = @_ }\n1;\n",
);
const SPLIT_A: (&str, &str) = ("/p/lib/SplitA.pm", "package Split;\nsub a_one { 1 }\n1;\n");
const SPLIT_B: (&str, &str) = ("/p/lib/SplitB.pm", "package Other;\nsub b_one { 1 }\npackage Split;\nsub b_one { 2 }\n1;\n");

/// Where go-to-definition on the last `name` of `asker` lands, as
/// (file, 0-based line).
fn lands(asker: (&str, &str), name: &str, files: &[(&str, &str)]) -> Vec<(String, usize)> {
    let index = ModuleIndex::new_for_test();
    let read = |(path, source): &(&str, &str)| {
        let mut analysis = parse(source);
        analysis.set_origin(Some(std::path::Path::new(path)));
        analysis
    };
    for file in files {
        index.insert_workspace_for_test(PathBuf::from(file.0), read(file));
    }
    let origin = read(&asker);
    let at = asker.1.rfind(name).unwrap();
    let before = &asker.1[..at];
    let point = tree_sitter::Point { row: before.matches('\n').count(), column: at - before.rfind('\n').map_or(0, |i| i + 1) };
    let key = FileKey::Path(CanonicalPath::fixture(PathBuf::from(asker.0)));
    let open = OpenDocs::new();
    let set = resolve(&open, &origin, key, point, Some(&index), OverrideScope::default());
    let file = |key: &FileKey| key.canonical_path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    set.definitions().iter().map(|l| (file(&l.key), l.span.start.row)).collect()
}

/// The parameter names `package::name` takes, read where it is declared.
fn params(package: &str, name: &str, files: &[(&str, &str)]) -> Vec<String> {
    let index = ModuleIndex::new_for_test();
    for (path, source) in files {
        index.insert_workspace_for_test(PathBuf::from(path), parse(source));
    }
    let at = crate::model::file_analysis::declaration_of(&index, package, name).unwrap();
    let view = crate::model::file_analysis::CrossFileLookup::whole_present(&index, &at.module);
    let sub = at.sub_info(&view).unwrap();
    let params = sub.params();
    params.iter().map(|p| p.name.clone()).collect()
}

fn at(file: (&str, &str), line: usize) -> Vec<(String, usize)> {
    vec![(file.0.to_string(), line)]
}

#[test]
fn a_method_is_its_own_package_s_not_the_file_s_first_of_that_name() {
    assert_eq!(lands(("/p/a.pl", "use Two;\nTwo::Inner->make(1);\n"), "make", &[TWO]), at(TWO, 3));
    assert_eq!(lands(("/p/a.pl", "use Two;\nTwo->make(1);\n"), "make", &[TWO]), at(TWO, 1));
    assert_eq!(lands(("/p/a.pl", "use Two;\nTwo::Inner::make(1);\n"), "make", &[TWO]), at(TWO, 3));
    assert_eq!(params("Two::Inner", "make", &[TWO]), ["$class", "$inner"]);
}

#[test]
fn an_import_is_the_sub_the_module_exports_not_a_private_twin() {
    assert_eq!(lands(("/p/a.pl", "use Exp qw(run);\nrun(1);\n"), "run", &[EXP]), at(EXP, 5));
    assert_eq!(params("Exp", "run", &[EXP]), ["$public"]);
}

#[test]
fn a_method_of_a_split_package_is_found_in_the_file_declaring_it() {
    assert_eq!(lands(("/p/a.pl", "use SplitA;\nuse SplitB;\nSplit->b_one;\n"), "b_one", &[SPLIT_A, SPLIT_B]), at(SPLIT_B, 3));
}

#[test]
fn a_name_no_file_declares_lands_on_every_file_of_its_package() {
    let mut found = lands(("/p/a.pl", "use SplitA;\nuse SplitB;\nSplit::missing();\n"), "missing", &[SPLIT_A, SPLIT_B]);
    found.sort();
    assert_eq!(found, [at(SPLIT_A, 0), at(SPLIT_B, 2)].concat());
}

#[test]
fn the_copy_a_use_lib_names_answers() {
    // A root counts once its directory is there.
    let root = std::env::temp_dir().join(format!("declared-use-lib-{}", std::process::id()));
    std::fs::create_dir_all(root.join("t/lib")).unwrap();
    let root = root.canonicalize().unwrap();
    let path = |p: &str| root.join(p).to_string_lossy().into_owned();
    let (real, mock, test) = (path("lib/Dup.pm"), path("t/lib/Dup.pm"), path("t/a.t"));
    let real = (real.as_str(), "package Dup;\nsub m { my ($class, $real) = @_ }\n1;\n");
    let mock = (mock.as_str(), "package Dup;\n\n\nsub m { my ($class, $mock) = @_ }\n1;\n");
    let asker = format!("use lib '{}';\nuse Dup;\nDup->m(1);\n", path("t/lib"));
    assert_eq!(lands((&test, &asker), "m(1)", &[real, mock]), at(mock, 3));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn an_installed_name_reads_as_the_sub_it_was_handed() {
    let install = |right: &str| format!("package Impl;\nsub first {{ my ($x) = @_ }}\nsub real {{ my ($self, $y) = @_ }}\n*Pub::shown = {right};\n1;\n");
    for (right, line, takes) in [
        ("\\&real", 2, vec!["$self", "$y"]),
        ("__PACKAGE__->can('real')", 2, vec!["$self", "$y"]),
        ("Impl->can('first')", 1, vec!["$x"]),
        ("sub { my ($z) = @_ }", 3, vec!["$z"]),
    ] {
        let source = install(right);
        let file = ("/p/lib/Impl.pm", source.as_str());
        assert_eq!(lands(("/p/a.pl", "use Impl;\nPub->shown(1);\n"), "shown", &[file]), at(file, line), "{right}");
        assert_eq!(params("Pub", "shown", &[file]), takes, "{right}");
    }
}

#[test]
fn an_install_of_an_installed_name_reads_as_the_sub_behind_both() {
    let file = ("/p/lib/Impl.pm", "package Impl;\nsub real { my ($y) = @_ }\n*mid = \\&real;\n*Pub::shown = \\&mid;\n1;\n");
    assert_eq!(params("Pub", "shown", &[file]), ["$y"]);
}
