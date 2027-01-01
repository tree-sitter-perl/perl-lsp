//! The Python pack's use-map: the module a file is, its import rows, and
//! the identities its classes and class spellings carry.

use crate::solver::graph::Beside;
use crate::model::file_analysis::ObjectOf;
#[cfg(feature = "python")]
use crate::model::file_analysis::Acquire;
use super::*;
use crate::build::packs::{python_file_module, python_pack};
use crate::build::walk_markers::{MarkedDirs, MarkerSnapshot};
use crate::model::file_analysis::{FileAnalysis, InferredType, SymKind};
use std::path::Path;
use tree_sitter::Point;

fn module(segments: &[&str], is_package: bool) -> FileModule {
    FileModule { segments: segments.iter().map(|s| s.to_string()).collect(), is_package }
}

fn skel_in(src: &str, m: Option<&FileModule>) -> SkeletonAnalysis {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_python::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    extract_in(&tree, src.as_bytes(), &python_pack(), m).unwrap()
}

fn py_in(src: &str, m: Option<&FileModule>) -> FileAnalysis {
    skel_in(src, m).into_file_analysis()
}

/// A scratch tree of files, removed when dropped.
struct Tree(std::path::PathBuf);

impl Tree {
    fn new(tag: &str, files: &[(&str, &str)]) -> Self {
        let root = std::env::temp_dir().join(format!("py-use-map-{tag}-{}", std::process::id()));
        for (rel, text) in files {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        Tree(root)
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

#[test]
fn a_file_is_the_module_its_package_chain_names() {
    let t = Tree::new("modpath", &[
        ("src/pkg/__init__.py", ""),
        ("src/pkg/sub/__init__.py", ""),
        ("src/pkg/sub/models.py", ""),
        ("loose/script.py", ""),
    ]);
    // no walk covers the tree: the disk answers
    let of = |rel: &str| python_file_module(&t.0.join(rel), &MarkedDirs::on_disk("__init__.py"));
    assert_eq!(of("src/pkg/sub/models.py"), Some(module(&["pkg", "sub", "models"], false)));
    assert_eq!(of("src/pkg/sub/__init__.py"), Some(module(&["pkg", "sub"], true)));
    // no package above it, and no workspace root containing it: its stem
    assert_eq!(of("loose/script.py"), Some(module(&["script"], false)));
    // a snapshot of another walk covers none of it
    let other = MarkerSnapshot::from_walk("__init__.py", Path::new("/elsewhere"), &[]);
    let of = |rel: &str| python_file_module(&t.0.join(rel), &MarkedDirs::over(&other));
    assert_eq!(of("src/pkg/sub/models.py"), Some(module(&["pkg", "sub", "models"], false)));
}

/// The walk's snapshot names modules with no filesystem access: none of
/// these directories exist.
#[test]
fn a_walk_snapshot_names_modules_without_the_disk() {
    let root = Path::new("/no/such/workspace");
    let files: Vec<std::path::PathBuf> = [
        "src/pkg/__init__.py",
        "src/pkg/sub/__init__.py",
        "src/pkg/sub/models.py",
        "src/pkg/plain/view.py",
        "tools/run.py",
    ]
    .iter()
    .map(|rel| root.join(rel))
    .collect();
    let snap = MarkerSnapshot::from_walk("__init__.py", root, &files);
    let dirs = MarkedDirs::over(&snap);
    let of = |rel: &str| python_file_module(&root.join(rel), &dirs);
    assert_eq!(of("src/pkg/sub/models.py"), Some(module(&["pkg", "sub", "models"], false)));
    assert_eq!(of("src/pkg/sub/__init__.py"), Some(module(&["pkg", "sub"], true)));
    // its own directory is no package: named from the walk's root
    assert_eq!(of("src/pkg/plain/view.py"), Some(module(&["src", "pkg", "plain", "view"], false)));
    assert_eq!(of("tools/run.py"), Some(module(&["tools", "run"], false)));
}

/// A blob filed under a module its path no longer names is not current —
/// the warm scan re-analyzes it — and a marker noted through the snapshot
/// is what makes it so.
#[cfg(feature = "python")]
#[test]
fn a_noted_marker_makes_old_filings_stale() {
    use crate::build::walk_markers;
    let t = Tree::new("noted", &[("src/pkg/mod.py", "class W:\n    pass\n")]);
    let root = t.0.clone();
    let file = root.join("src/pkg/mod.py");
    let init = root.join("src/pkg/__init__.py");
    walk_markers::record_walk("__init__.py", &root, std::slice::from_ref(&file));
    let reg = crate::build::language_driver::LanguageRegistry::compiled();
    let driver = reg.for_id("python").expect("python driver");
    let before = driver.analyze_with_path("class W:\n    pass\n", Some(&file));
    assert_eq!(before.pack.file_module, Some(module(&["src", "pkg", "mod"], false)));
    assert!(driver.path_inputs_current(&file, &before));
    let gen = walk_markers::generation_covering("__init__.py", &file).unwrap();

    // The snapshot answers, not the disk: creating the file alone changes nothing.
    std::fs::write(&init, "").unwrap();
    assert!(driver.path_inputs_current(&file, &before));
    assert_eq!(walk_markers::note_marker("__init__.py", &init, true), Some(root.join("src/pkg")));
    assert!(walk_markers::generation_covering("__init__.py", &file).unwrap() > gen);
    assert!(!driver.path_inputs_current(&file, &before), "filed as src.pkg.mod, now pkg.mod");
    let after = driver.analyze_with_path("class W:\n    pass\n", Some(&file));
    assert_eq!(after.pack.file_module, Some(module(&["pkg", "mod"], false)));
    // noting what the snapshot already holds is no change
    assert_eq!(walk_markers::note_marker("__init__.py", &init, true), None);
    // a file of another name is no marker
    assert_eq!(walk_markers::note_marker("__init__.py", &file, false), None);
}

#[test]
fn imports_are_rows_of_the_parts_they_bind() {
    let m = module(&["pkg", "sub", "mod"], false);
    let skel = skel_in(
        "from a.b import C as D\nimport a.b\nimport a.b as c\nfrom . import y\nfrom ..x import Z\n\
         from .. import w\nfrom x import V\nfrom .m.n import U as T\n",
        Some(&m),
    );
    // the modules the statements load stay the import list
    assert!(skel.imports.iter().any(|i| i == "a.b"), "{:?}", skel.imports);
    let fa = skel.into_file_analysis();
    let rows: Vec<(&str, &str, Option<&str>)> = fa
        .pack
        .use_rows
        .iter()
        .map(|r| (r.name.namespace.as_str(), r.name.leaf.as_str(), r.alias.as_deref()))
        .collect();
    assert_eq!(
        rows,
        [
            ("a.b", "C", Some("D")),
            ("", "a", None),
            ("a", "b", Some("c")),
            ("pkg.sub", "y", None),
            ("pkg.x", "Z", None),
            ("pkg", "w", None),
            ("x", "V", None),
            ("pkg.sub.m.n", "U", Some("T")),
        ]
    );
}

#[test]
fn classes_parents_and_annotations_carry_identities() {
    let m = module(&["pkg", "mod"], false);
    let src = "\
class Early(C):
    pass
from a.b import C as D
import a.b as c
class K(D, c.E, Local):
    def run(self):
        pass
def f():
    from q import R
    class L(R):
        pass
class M(R):
    pass
x: D = make()
def g(v):
    if isinstance(v, D):
        v.run()
";
    let fa = py_in(src, Some(&m));
    let classes: Vec<(String, Option<String>)> =
        fa.symbols().iter().filter(|s| s.kind == SymKind::Class).map(|s| (s.name.clone(), s.package.clone())).collect();
    assert_eq!(
        classes,
        [
            ("pkg.mod.Early".to_string(), Some("pkg.mod".to_string())),
            ("pkg.mod.K".to_string(), Some("pkg.mod".to_string())),
            ("pkg.mod.L".to_string(), Some("pkg.mod".to_string())),
            ("pkg.mod.M".to_string(), Some("pkg.mod".to_string())),
        ]
    );
    // an import binds from where it runs, in the scope it runs in
    assert_eq!(fa.declared_parents("pkg.mod.Early"), ["pkg.mod.C"]);
    assert_eq!(fa.declared_parents("pkg.mod.K"), ["a.b.C", "a.b.E", "pkg.mod.Local"]);
    assert_eq!(fa.declared_parents("pkg.mod.L"), ["q.R"]);
    assert_eq!(fa.declared_parents("pkg.mod.M"), ["pkg.mod.R"]);
    let run = fa.symbols().iter().find(|s| s.name == "run").unwrap();
    assert_eq!(run.package.as_deref(), Some("pkg.mod.K"));
    assert_eq!(
        fa.inferred_type_via_bag("x", Point::new(14, 0)),
        Some(InferredType::ClassName("a.b.C".into()))
    );
    assert_eq!(
        fa.inferred_type_via_bag("v", Point::new(16, 8)),
        Some(InferredType::ClassName("a.b.C".into()))
    );
}

/// A class's uses in another module reach it by identity — from a parent
/// clause, the import that binds it, or a call that constructs it —
/// never the same-leaf class of `pkg.legacy`.
#[cfg(feature = "python")]
#[test]
fn a_class_resolves_across_modules_by_identity() {
    use crate::build::language_driver::LanguageRegistry;
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let t = Tree::new("xfile", &[
        ("pkg/__init__.py", ""),
        ("pkg/models.py", "class User:\n    def name(self):\n        return 1\n"),
        ("pkg/legacy.py", "class User:\n    pass\n"),
        ("pkg/views.py", "from pkg.models import User\n\nclass Admin(User):\n    pass\n\nu = User()\n"),
    ]);
    let driver = LanguageRegistry::compiled().for_path(std::path::Path::new("x.py")).unwrap();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    for rel in ["pkg/models.py", "pkg/legacy.py", "pkg/views.py"] {
        let p = t.0.join(rel);
        let src = std::fs::read_to_string(&p).unwrap();
        idx.insert_workspace_for_test(p.clone(), driver.analyze_with_path(&src, Some(&p)));
    }
    let p_views = t.0.join("pkg/views.py");
    let fa = idx.workspace_file_for_test(&p_views).unwrap();
    assert_eq!(fa.declared_parents("pkg.views.Admin"), ["pkg.models.User"]);
    let store = OpenDocs::new();
    let name_of = |k: &FileKey| match k {
        FileKey::Path(p) => p.file_name().unwrap().to_string_lossy().to_string(),
        FileKey::Url(u, _) => u.to_string(),
    };
    let want_edits: Vec<(String, usize, usize)> =
        [("models.py", 0, 6), ("views.py", 0, 23), ("views.py", 2, 12), ("views.py", 5, 4)]
            .iter()
            .map(|(f, r, c)| (f.to_string(), *r, *c))
            .collect();
    // the parent clause, the import's name, the constructing call
    for (row, column) in [(2, 12), (0, 23), (5, 4)] {
        let at = Point { row, column };
        let cs = resolve(&store, &fa, FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(p_views.clone())), at, Some(&idx), OverrideScope::default());
        let defs: Vec<(String, usize)> = cs.definitions().iter().map(|d| (name_of(&d.key), d.span.start.row)).collect();
        assert_eq!(defs, [("models.py".to_string(), 0)], "goto-def from {at:?}");
        let mut edits: Vec<(String, usize, usize)> = cs
            .rename_edits("Member")
            .unwrap()
            .into_iter()
            .map(|(l, _)| (name_of(&l.key), l.span.start.row, l.span.start.column))
            .collect();
        edits.sort();
        assert_eq!(edits, want_edits, "rename from {at:?}");
    }
}

/// A call of a class this module declares constructs it, whatever
/// namespace the class is filed under.
#[test]
fn calling_a_local_class_constructs_it() {
    let m = module(&["app", "shapes"], false);
    let fa = py_in("class Widget:\n    def grow(self):\n        pass\n\nw = Widget()\n", Some(&m));
    assert_eq!(
        fa.inferred_type_via_bag("w", Point::new(5, 0)),
        Some(InferredType::ClassName(ObjectOf::exactly("app.shapes.Widget")))
    );
    // and its members file under that identity
    let members: Vec<String> =
        fa.complete_methods_for_class("app.shapes.Widget", None).into_iter().map(|c| c.label).collect();
    assert!(members.iter().any(|m| m == "grow"), "{members:?}");
}

/// A value inside an assignment's right-hand side is not the variable's:
/// `w = Widget()[0]` is an element, not a `Widget`. A transparent wrapper
/// still holds its operand's value.
#[test]
fn a_value_inside_the_right_hand_side_is_not_the_variables() {
    let src = "class Widget:\n    pass\n\nw = Widget()[0]\np = (Widget())\nq = ((p))\n";
    let fa = py_in(src, None);
    let widget = Some(InferredType::ClassName(ObjectOf::exactly("Widget")));
    assert_eq!(fa.inferred_type_via_bag("w", Point::new(6, 0)), Some(InferredType::Unknown));
    assert_eq!(fa.inferred_type_via_bag("p", Point::new(6, 0)), widget);
    assert_eq!(fa.inferred_type_via_bag("q", Point::new(6, 0)), widget, "parentheses hold a variable's value too");
}

/// `a = b = f()` gives every target the one value, a member too, and
/// `(m := f())` is the value it binds.
#[test]
fn an_assignment_read_as_a_value_is_what_it_assigns() {
    let src = "class Widget:\n    pass\n\na = b = Widget()\nc = (m := Widget())\n\nclass Box:\n    def __init__(self):\n        self.w = w = Widget()\n    def run(self):\n        got = self.w\n        return got\n";
    let fa = py_in(src, None);
    let widget = Some(InferredType::ClassName(ObjectOf::exactly("Widget")));
    assert_eq!(fa.inferred_type_via_bag("a", Point::new(5, 0)), widget);
    assert_eq!(fa.inferred_type_via_bag("b", Point::new(5, 0)), widget);
    assert_eq!(fa.inferred_type_via_bag("c", Point::new(5, 0)), widget);
    let member = Some(InferredType::Open(Box::new(InferredType::ClassName(ObjectOf::exactly("Widget"))), Beside::Anything));
    assert_eq!(fa.inferred_type_via_bag("got", Point::new(11, 8)), member, "written through a member another file may write too");
}

/// Calling a class constructs it, so the call is a reference to the class
/// and its value an instance — the language data PHP declares the other
/// way (`php_pack_tests::calling_a_class_name_is_a_function_call`).
#[test]
fn calling_a_class_names_it() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    use crate::model::file_analysis::{RefKind, RenameKind, Span};
    let m = module(&["app"], false);
    let fa = py_in("class Foo:\n    pass\nclass Bar(Foo):\n    pass\nFoo()\n", Some(&m));

    let call = fa
        .refs()
        .iter()
        .find(|r| matches!(r.kind, RefKind::FunctionCall) && r.target_name == "Foo")
        .expect("the call is a ref");
    assert_eq!(fa.class_named_by_call(call, None).as_deref(), Some("app.Foo"));
    assert!(matches!(
        fa.rename_kind_at(Point::new(4, 1), None),
        Some(RenameKind::Package(ref c)) if c == "app.Foo"
    ));
    let call_span = Span { start: Point::new(4, 0), end: Point::new(4, 5) };
    assert_eq!(fa.expr_type_at_span(call_span, None), Some(InferredType::ClassName(ObjectOf::exactly("app.Foo"))));

    // the class's references, from its parent clause, take in the call
    let path = std::path::PathBuf::from("/fake/py/app.py");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(path.clone(), fa);
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let store = OpenDocs::new();
    let cs = resolve(&store, &fa, FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path)), Point::new(2, 11), Some(&idx), OverrideScope::default());
    let mut rows: Vec<usize> = cs.rename_edits("Baz").unwrap().into_iter().map(|(l, _)| l.span.start.row).collect();
    rows.sort();
    assert_eq!(rows, [0, 2, 4]);
}


/// Analyze `files` (relative to a scratch tree) through the python driver
/// into one index, in the order given.
#[cfg(feature = "python")]
fn indexed(tag: &str, files: &[(&str, &str)]) -> (Tree, crate::index::module_index::ModuleIndex) {
    use crate::build::language_driver::LanguageRegistry;
    let t = Tree::new(tag, files);
    let driver = LanguageRegistry::compiled().for_path(std::path::Path::new("x.py")).unwrap();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    for (rel, _) in files.iter().filter(|(rel, _)| !rel.ends_with("__init__.py")) {
        let p = t.0.join(rel);
        let src = std::fs::read_to_string(&p).unwrap();
        idx.insert_workspace_for_test(p.clone(), driver.analyze_with_path(&src, Some(&p)));
    }
    (t, idx)
}

/// The defining files' names and rows of the set's goto-def answer at
/// `at`, its hover candidate's file, and the labels it carries.
#[cfg(feature = "python")]
fn landing(
    idx: &crate::index::module_index::ModuleIndex,
    path: &std::path::Path,
    at: Point,
) -> (Vec<(String, usize)>, Option<String>, Vec<Option<String>>) {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let name_of = |k: &FileKey| match k {
        FileKey::Path(p) => p.file_name().unwrap().to_string_lossy().to_string(),
        FileKey::Url(u, _) => u.to_string(),
    };
    let fa = idx.workspace_file_for_test(path).unwrap();
    let store = OpenDocs::new();
    let cs = resolve(&store, &fa, FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path.to_path_buf())), at, Some(idx), OverrideScope::default());
    let defs = cs.definitions();
    (
        defs.iter().map(|d| (name_of(&d.key), d.span.start.row)).collect(),
        cs.hover_candidate().map(|d| name_of(&d.key)),
        defs.iter().map(|d| d.label.clone()).collect(),
    )
}

/// The member `name` as `class`'s ancestry answers it, through `path`'s
/// own scope.
#[cfg(feature = "python")]
fn member_on(
    idx: &crate::index::module_index::ModuleIndex,
    path: &std::path::Path,
    class: &str,
) -> Option<crate::model::file_analysis::MethodResolution> {
    use crate::build::language_driver::LanguageRegistry;
    use crate::model::file_analysis::{CrossFileLookup, ScopedLookup};
    let fa = idx.workspace_file_for_test(path).unwrap();
    let base: &dyn CrossFileLookup = idx;
    let vis = LanguageRegistry::pack_visibility(&fa.language);
    let scoped = ScopedLookup::for_origin(base, &fa, None, vis);
    fa.resolve_method_in_ancestors(class, "name", Some(&scoped))
}

#[cfg(feature = "python")]
fn widening_codes(idx: &crate::index::module_index::ModuleIndex, path: &std::path::Path) -> Vec<(usize, usize, String)> {
    let fa = idx.workspace_file_for_test(path).unwrap();
    crate::lsp::symbols::found_by(crate::model::checks::Check::ResolvedByWidening, &fa, idx)
        .into_iter()
        .map(|d| (d.range.start.line as usize, d.range.start.character as usize, d.message.clone()))
        .collect()
}

/// Two classes share the leaf `User`, and the stranger's file sorts first:
/// the leaf is registered for widening, yet every lane lands on the
/// identity the file imports.
#[cfg(feature = "python")]
#[test]
fn a_same_leaf_class_never_competes_with_the_identity() {
    use crate::model::file_analysis::{CrossFileLookup, MethodResolution};
    let (t, idx) = indexed("leafexact", &[
        ("pkg/__init__.py", ""),
        ("pkg/a_legacy.py", "class User:\n    def name(self):\n        return 2\n"),
        ("pkg/models.py", "class User:\n    def name(self):\n        return 1\n"),
        ("pkg/views.py", "from pkg.models import User\n\nclass Admin(User):\n    pass\n"),
    ]);
    assert_eq!(idx.leaf_def_candidates("User").len(), 2, "the leaf is registered");
    assert!(idx.def_candidates("User", Acquire::Land).is_empty(), "and answers no name lookup");
    let views = t.0.join("pkg/views.py");
    for at in [Point::new(0, 23), Point::new(2, 12)] {
        let (defs, hover, labels) = landing(&idx, &views, at);
        assert_eq!(defs, [("models.py".to_string(), 0)], "goto-def from {at:?}");
        assert_eq!(hover.as_deref(), Some("models.py"), "hover from {at:?}");
        assert_eq!(labels, [None]);
    }
    assert!(matches!(
        member_on(&idx, &views, "pkg.views.Admin"),
        Some(MethodResolution::CrossFile { ref class, widened: false, .. }) if class == "pkg.models.User"
    ));
    assert!(widening_codes(&idx, &views).is_empty());
}

/// A class imported from a module nothing indexes answers through its
/// leaf, and says so: goto-def and hover land on the stand-in, labeled; a
/// member found there is stamped widened; the diagnostic names both. Once
/// the module is indexed, the identity takes over.
#[cfg(feature = "python")]
#[test]
fn an_unindexed_identity_widens_to_its_leaf_out_loud() {
    use crate::model::file_analysis::MethodResolution;
    let files = [
        ("pkg/__init__.py", ""),
        ("pkg/legacy.py", "class User:\n    def name(self):\n        return 2\n"),
        ("pkg/vendored.py", "from vendor.lib import User as VU\n\nclass Sub(VU):\n    pass\n"),
    ];
    let (t, idx) = indexed("leafwide", &files);
    let vendored = t.0.join("pkg/vendored.py");
    let fa = idx.workspace_file_for_test(&vendored).unwrap();
    assert_eq!(fa.declared_parents("pkg.vendored.Sub"), ["vendor.lib.User"]);
    let (defs, hover, labels) = landing(&idx, &vendored, Point::new(2, 10));
    assert_eq!(defs, [("legacy.py".to_string(), 0)]);
    assert_eq!(hover.as_deref(), Some("legacy.py"));
    assert_eq!(labels, [Some("widened: `pkg.legacy.User` stands in for `vendor.lib.User`".to_string())]);
    assert!(matches!(
        member_on(&idx, &vendored, "pkg.vendored.Sub"),
        Some(MethodResolution::CrossFile { ref class, widened: true, .. }) if class == "pkg.legacy.User"
    ));
    let msg = "nothing indexed declares `vendor.lib.User`; resolved by its leaf to `pkg.legacy.User`".to_string();
    // at the class reference (an import's name is no class token here)
    assert_eq!(widening_codes(&idx, &vendored), [(2, 10, msg)]);

    // the module arrives: exact again, and quiet
    let mut with_vendor = files.to_vec();
    with_vendor.push(("vendor/__init__.py", ""));
    with_vendor.push(("vendor/lib.py", "class User:\n    def name(self):\n        return 3\n"));
    let (t, idx) = indexed("leafwide2", &with_vendor);
    let vendored = t.0.join("pkg/vendored.py");
    let (defs, _, labels) = landing(&idx, &vendored, Point::new(2, 10));
    assert_eq!(defs, [("lib.py".to_string(), 0)]);
    assert_eq!(labels, [None]);
    assert!(matches!(
        member_on(&idx, &vendored, "pkg.vendored.Sub"),
        Some(MethodResolution::CrossFile { ref class, widened: false, .. }) if class == "vendor.lib.User"
    ));
    assert!(widening_codes(&idx, &vendored).is_empty());
}

/// A package's `__init__` re-exports what it imports at its top level:
/// `pkg.Group` IS `pkg.core.Group`. Every lane lands on it exactly — no
/// stand-in, though a same-leaf stranger is indexed — and the ancestry
/// walk climbs through it to its parents. An import inside a function
/// binds no member.
#[cfg(feature = "python")]
#[test]
fn a_package_member_is_the_class_its_init_imports() {
    use crate::build::language_driver::LanguageRegistry;
    use crate::model::file_analysis::MethodResolution;
    let files = [
        (
            "pkg/__init__.py",
            "from .core import Group\nfrom .loaders import BaseLoader as Loader\n\ndef lazy():\n    from .loaders import BaseLoader as Hidden\n    return Hidden\n",
        ),
        ("pkg/base.py", "class Base:\n    def name(self):\n        return 1\n"),
        ("pkg/core.py", "from .base import Base\n\nclass Group(Base):\n    pass\n"),
        ("pkg/loaders.py", "class BaseLoader:\n    pass\n"),
        ("other/__init__.py", ""),
        ("other/group.py", "class Group:\n    pass\n"),
        (
            "app.py",
            "import pkg\nfrom pkg import Loader\n\nclass G(pkg.Group):\n    pass\n\nclass L(Loader):\n    pass\n\nclass S(Loader[int], pkg.Group[str]):\n    pass\n",
        ),
    ];
    let t = Tree::new("members", &files);
    let driver = LanguageRegistry::compiled().for_path(std::path::Path::new("x.py")).unwrap();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    for (rel, src) in files {
        let p = t.0.join(rel);
        idx.insert_workspace_for_test(p.clone(), driver.analyze_with_path(src, Some(&p)));
    }
    let init = idx.workspace_file_for_test(&t.0.join("pkg/__init__.py")).unwrap();
    assert_eq!(
        init.module_members().collect::<Vec<_>>(),
        [
            ("pkg.Group".to_string(), "pkg.core.Group".to_string()),
            ("pkg.Loader".to_string(), "pkg.loaders.BaseLoader".to_string()),
        ]
    );
    let app = t.0.join("app.py");
    // a generic base is the class it subscripts
    assert_eq!(idx.workspace_file_for_test(&app).unwrap().declared_parents("app.S"), ["pkg.Loader", "pkg.Group"]);
    for (at, file, row) in [(Point::new(3, 12), "core.py", 2), (Point::new(6, 8), "loaders.py", 0)] {
        let (defs, hover, labels) = landing(&idx, &app, at);
        assert_eq!(defs, [(file.to_string(), row)], "goto-def from {at:?}");
        assert_eq!(hover.as_deref(), Some(file), "hover from {at:?}");
        assert_eq!(labels, [None], "no stand-in from {at:?}");
    }
    assert!(matches!(
        member_on(&idx, &app, "app.G"),
        Some(MethodResolution::CrossFile { ref class, widened: false, .. }) if class == "pkg.base.Base"
    ));
    assert!(widening_codes(&idx, &app).is_empty());
}

/// A class body is a namespace for the code written directly in it: a
/// nested class is filed under its enclosing class, a bare name there
/// that the class declares names the nested class first, and a method —
/// or a class nested one level further — sees past it to the module.
#[test]
fn a_class_body_is_a_namespace_for_its_own_code() {
    let m = module(&["pkg", "mod"], false);
    let src = "\
class Inner:
    pass
class Outer:
    class Inner:
        pass
    child: Inner = make()
    class Sub(Inner):
        peer: Inner = make()
    def build(self):
        x: Inner = make()
        class Local(Inner):
            pass
        return x
class Other(Outer.Inner):
    pass
";
    let fa = py_in(src, Some(&m));
    let classes: Vec<(&str, Option<&str>)> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Class)
        .map(|s| (s.name.as_str(), s.package.as_deref()))
        .collect();
    assert_eq!(
        classes,
        [
            ("pkg.mod.Inner", Some("pkg.mod")),
            ("pkg.mod.Outer", Some("pkg.mod")),
            ("pkg.mod.Outer.Inner", Some("pkg.mod.Outer")),
            ("pkg.mod.Outer.Sub", Some("pkg.mod.Outer")),
            // a class in a method joins the namespace the method sees
            ("pkg.mod.Local", Some("pkg.mod")),
            ("pkg.mod.Other", Some("pkg.mod")),
        ]
    );
    // directly in Outer's body: the nested class, in an annotation and a
    // parent clause alike
    assert_eq!(fa.inferred_type_via_bag("child", Point::new(5, 4)), Some(InferredType::ClassName("pkg.mod.Outer.Inner".into())));
    assert_eq!(fa.declared_parents("pkg.mod.Outer.Sub"), ["pkg.mod.Outer.Inner"]);
    // Sub's body and build's body see past Outer to the module's class
    // (each declared type holds from the end of its write)
    assert_eq!(fa.inferred_type_via_bag("peer", Point::new(7, 28)), Some(InferredType::ClassName("pkg.mod.Inner".into())));
    assert_eq!(fa.inferred_type_via_bag("x", Point::new(9, 25)), Some(InferredType::ClassName("pkg.mod.Inner".into())));
    assert_eq!(fa.declared_parents("pkg.mod.Local"), ["pkg.mod.Inner"]);
    // a dotted spelling hangs its leaf off the class its head names
    assert_eq!(fa.declared_parents("pkg.mod.Other"), ["pkg.mod.Outer.Inner"]);
    // the lane holds the module alone: a class body is no namespace
    assert_eq!(fa.namespace_at(Point::new(5, 4)), Some("pkg.mod"));
    assert_eq!(fa.namespace_at(Point::new(9, 8)), Some("pkg.mod"));
    // a class header is written in the scope around the class, so the
    // reference there names what the edge does
    let header = fa.refs().iter().find(|r| r.span.start == Point::new(6, 14)).expect("the base is a reference");
    assert_eq!(fa.spelled_identity(header), "pkg.mod.Outer.Inner");
}

/// A base is written in the scope its class is declared in: `B(A)` in
/// `Outer`'s body names the sibling `Outer.A`, never a class B declares
/// itself, though B's own scope covers its header.
#[test]
fn a_parent_clause_names_a_sibling_nested_class() {
    let m = module(&["pkg", "mod"], false);
    let src = "\
class A:
    pass
class Outer:
    class A:
        pass
    class B(A):
        class A:
            pass
";
    let fa = py_in(src, Some(&m));
    assert_eq!(fa.declared_parents("pkg.mod.Outer.B"), ["pkg.mod.Outer.A"]);
    assert!(fa.symbols().iter().any(|s| s.kind == SymKind::Class && s.name == "pkg.mod.Outer.B.A"));
    let base = fa.refs().iter().find(|r| r.span.start == Point::new(5, 12)).expect("the base is a reference");
    assert_eq!(fa.spelled_identity(base), "pkg.mod.Outer.A");
}

/// A bare head no scope on the chain declares falls to the module, where
/// the file's imports bind first, exactly as at module level.
#[test]
fn a_head_the_class_does_not_declare_falls_to_the_module() {
    let m = module(&["pkg", "mod"], false);
    let src = "\
from lib.models import Imported
class Outer:
    class Inner:
        pass
    own: Helper = make()
    other: Imported = make()
";
    let fa = py_in(src, Some(&m));
    assert_eq!(fa.inferred_type_via_bag("own", Point::new(4, 4)), Some(InferredType::ClassName("pkg.mod.Helper".into())));
    assert_eq!(fa.inferred_type_via_bag("other", Point::new(5, 4)), Some(InferredType::ClassName("lib.models.Imported".into())));
}

/// A def's header runs where the def is written. In a method of `Outer`
/// the parameter annotation, the default, the return annotation, like a
/// sibling's base list, name `Outer`'s nested class; the method's body
/// sees past the class to the module, and the parameter names are the
/// method's locals.
#[test]
fn a_header_resolves_in_the_scope_its_def_is_written_in() {
    use crate::model::file_analysis::{RefKind, ScopeKind};
    let m = module(&["pkg", "mod"], false);
    let src = "\
class Inner:
    pass
class Outer:
    class Inner:
        pass
    class Sub(Inner):
        pass
    def m(self, x: Inner = Inner()) -> Inner:
        return Inner()
";
    let fa = py_in(src, Some(&m));
    let named_at = |row: usize, column: usize| {
        let r = fa.refs().iter().find(|r| r.span.start == Point::new(row, column)).expect("a reference");
        fa.spelled_identity(r)
    };
    // the base list, the annotation, the default, the return annotation
    assert_eq!(fa.declared_parents("pkg.mod.Outer.Sub"), ["pkg.mod.Outer.Inner"]);
    for (at, what) in [((5, 14), "base"), ((7, 19), "annotation"), ((7, 27), "default"), ((7, 39), "return annotation")] {
        assert_eq!(named_at(at.0, at.1), "pkg.mod.Outer.Inner", "the {what}");
    }
    let default = fa.refs().iter().find(|r| r.span.start == Point::new(7, 27) && matches!(r.kind, RefKind::FunctionCall)).unwrap();
    assert_eq!(fa.class_named_by_call(default, None).as_deref(), Some("pkg.mod.Outer.Inner"));
    // the body reads past the class
    assert_eq!(named_at(8, 15), "pkg.mod.Inner");
    // the parameters bind in the method, not in the class body
    let x = fa.resolve_variable("x", Point::new(8, 8)).expect("x is in scope in the body");
    assert!(matches!(fa.scope(x.scope).kind, ScopeKind::Sub { .. }), "{:?}", fa.scope(x.scope));
    assert!(fa.resolve_variable("x", Point::new(4, 8)).is_none());
}

/// A class attribute is the class's, not its methods': a bare read in a
/// method resolves to the module's variable of that name — the
/// declaration goto-def lands on and the type the bag answers — exactly
/// as Python reads it.
#[test]
fn a_method_reads_the_modules_variable_not_its_class_attribute() {
    let m = module(&["pkg", "mod"], false);
    let src = "\
class Inner:
    pass
x: Inner = make()
class Outer:
    class Inner:
        pass
    x: Inner = make()
    def build(self):
        return x
";
    let fa = py_in(src, Some(&m));
    // directly in the body, `x` is the class's own attribute
    assert_eq!(fa.inferred_type_via_bag("x", Point::new(6, 4)), Some(InferredType::ClassName("pkg.mod.Outer.Inner".into())));
    assert_eq!(fa.resolve_variable("x", Point::new(6, 5)).map(|s| s.span.start.row), Some(6));
    // in the method, it is the module's, as it may stand when the method runs
    assert_eq!(fa.inferred_type_via_bag("x", Point::new(8, 15)), Some(InferredType::Open(Box::new(InferredType::ClassName("pkg.mod.Inner".into())), Beside::Anything)));
    assert_eq!(fa.resolve_variable("x", Point::new(8, 15)).map(|s| s.span.start.row), Some(2));
}

/// A class body whose only statement is a callable has that callable's
/// exact span. The body is written in the CLASS, so the section is the
/// class's — and a use in the method still reads past it.
#[test]
fn a_one_method_class_body_is_the_classs_section() {
    let m = module(&["pkg", "mod"], false);
    let src = "\
class Inner:
    pass
class Outer:
    def build(self):
        x: Inner = make()
        return x
";
    let fa = py_in(src, Some(&m));
    assert_eq!(fa.namespace_at(Point::new(4, 8)), Some("pkg.mod"));
    assert_eq!(fa.inferred_type_via_bag("x", Point::new(5, 15)), Some(InferredType::ClassName("pkg.mod.Inner".into())));
}

/// A document that does not mark its class scope keeps the chain it
/// always had: the same source, the same pack but for `@scope.direct`,
/// and a method reads its class's attribute. Where a class is filed is no
/// lookup: one declared in a method is the method's, not a member of the
/// class, either way.
#[test]
fn an_unmarked_class_scope_still_reaches_its_methods() {
    let m = module(&["pkg", "mod"], false);
    let mut pack = python_pack();
    let plain = pack.query_source.replace("@scope.direct", "@scope");
    pack.query_source = Box::leak(plain.into_boxed_str());
    let src = "\
class Inner:
    pass
x: Inner = make()
class Outer:
    class Inner:
        pass
    x: Inner = make()
    def build(self):
        class Local(Inner):
            pass
        return x
";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_python::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = extract_in(&tree, src.as_bytes(), &pack, Some(&m)).unwrap().into_file_analysis();
    assert_eq!(fa.inferred_type_via_bag("x", Point::new(10, 15)), Some(InferredType::ClassName("pkg.mod.Outer.Inner".into())));
    assert_eq!(fa.resolve_variable("x", Point::new(10, 15)).map(|s| s.span.start.row), Some(6));
    assert!(fa.symbols().iter().any(|s| s.kind == SymKind::Class && s.name == "pkg.mod.Local"), "{:?}",
        fa.symbols().iter().filter(|s| s.kind == SymKind::Class).map(|s| s.name.as_str()).collect::<Vec<_>>());
    // the base in its header sees the class body the method sees
    assert_eq!(fa.declared_parents("pkg.mod.Local"), ["pkg.mod.Outer.Inner"]);
}

/// Without a module-level class of that leaf, a bare name in a method
/// names the module's (undeclared) class, never the nested one: the class
/// reference widens to it, out loud, as any undeclared identity does.
#[cfg(feature = "python")]
#[test]
fn a_method_never_reaches_its_class_body_by_a_bare_name() {
    let (t, idx) = indexed("nestedmethod", &[
        ("pkg/__init__.py", ""),
        ("pkg/mod.py", "class Outer:\n    class Inner:\n        pass\n    def build(self):\n        class Local(Inner):\n            pass\n"),
    ]);
    let path = t.0.join("pkg/mod.py");
    let fa = idx.workspace_file_for_test(&path).unwrap();
    assert_eq!(fa.declared_parents("pkg.mod.Local"), ["pkg.mod.Inner"]);
    let (defs, _, labels) = landing(&idx, &path, Point::new(4, 20));
    assert_eq!(defs, [("mod.py".to_string(), 1)]);
    assert_eq!(labels, [Some("widened: `pkg.mod.Outer.Inner` stands in for `pkg.mod.Inner`".to_string())]);
    let msg = "nothing indexed declares `pkg.mod.Inner`; resolved by its leaf to `pkg.mod.Outer.Inner`".to_string();
    assert_eq!(widening_codes(&idx, &path), [(4, 20, msg)]);
}

/// Django's per-model `class Meta:` — one leaf, one class per model. Each
/// is an identity of its own: a reference reaches the one it names, a
/// rename rewrites only it, and members never union across models.
#[cfg(feature = "python")]
#[test]
fn same_leaf_nested_classes_stay_apart() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let models = "\
class Base:
    class Meta:
        def abstract(self): pass
class Article(Base):
    class Meta(Base.Meta):
        def ordering(self): pass
class Comment(Base):
    class Meta:
        def verbose(self): pass
class Audit(Comment.Meta):
    pass
";
    let (t, idx) = indexed("djangometa", &[("app/__init__.py", ""), ("app/models.py", models)]);
    let path = t.0.join("app/models.py");
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let metas: Vec<&str> =
        fa.symbols().iter().filter(|s| s.kind == SymKind::Class && s.name.ends_with(".Meta")).map(|s| s.name.as_str()).collect();
    assert_eq!(metas, ["app.models.Base.Meta", "app.models.Article.Meta", "app.models.Comment.Meta"]);
    assert_eq!(fa.declared_parents("app.models.Article.Meta"), ["app.models.Base.Meta"]);

    // the reference in Article.Meta's header names Base.Meta alone
    let (defs, _, _) = landing(&idx, &path, Point::new(4, 20));
    assert_eq!(defs, [("models.py".to_string(), 1)]);
    let store = OpenDocs::new();
    let edits_from = |at: Point| {
        let cs = resolve(&store, &fa, FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path.clone())), at, Some(&idx), OverrideScope::default());
        let mut e: Vec<(usize, usize)> =
            cs.rename_edits("Options").unwrap().into_iter().map(|(l, _)| (l.span.start.row, l.span.start.column)).collect();
        e.sort();
        e
    };
    assert_eq!(edits_from(Point::new(4, 20)), [(1, 10), (4, 20)]);
    let (defs, _, _) = landing(&idx, &path, Point::new(9, 20));
    assert_eq!(defs, [("models.py".to_string(), 7)]);
    assert_eq!(edits_from(Point::new(9, 20)), [(7, 10), (9, 20)]);

    // the members each Meta declares, or inherits, of the three
    let members = |class: &str| -> Vec<String> {
        let mut v: Vec<String> = fa
            .complete_methods_for_class(class, None)
            .into_iter()
            .map(|c| c.label)
            .filter(|m| ["abstract", "ordering", "verbose"].contains(&m.as_str()))
            .collect();
        v.sort();
        v
    };
    assert_eq!(members("app.models.Comment.Meta"), ["verbose"]);
    assert_eq!(members("app.models.Base.Meta"), ["abstract"]);
    // Article's Meta inherits Base's, and only Base's
    assert_eq!(members("app.models.Article.Meta"), ["abstract", "ordering"]);
}

/// `Outer.Inner` written in another module, after `from pkg.models import
/// Outer`, names the nested class by its identity: as a parent, as an
/// annotation, as the reference a rename rewrites, and as goto-def's
/// landing — never the same-leaf class of `pkg.other`.
#[cfg(feature = "python")]
#[test]
fn a_dotted_spelling_reaches_a_nested_class_across_modules() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    use crate::model::file_analysis::MethodResolution;
    let (t, idx) = indexed("nestedxfile", &[
        ("pkg/__init__.py", ""),
        ("pkg/models.py", "class Outer:\n    class Inner:\n        def name(self):\n            return 1\n"),
        ("pkg/other.py", "class Inner:\n    def name(self):\n        return 2\n"),
        ("pkg/views.py", "from pkg.models import Outer\n\nclass V(Outer.Inner):\n    pass\n\nv: Outer.Inner = make()\n"),
    ]);
    let views = t.0.join("pkg/views.py");
    let fa = idx.workspace_file_for_test(&views).unwrap();
    assert_eq!(fa.declared_parents("pkg.views.V"), ["pkg.models.Outer.Inner"]);
    assert_eq!(
        fa.inferred_type_via_bag("v", Point::new(6, 0)),
        Some(InferredType::ClassName("pkg.models.Outer.Inner".into()))
    );
    assert!(matches!(
        member_on(&idx, &views, "pkg.views.V"),
        Some(MethodResolution::CrossFile { ref class, widened: false, .. }) if class == "pkg.models.Outer.Inner"
    ));
    let store = OpenDocs::new();
    let cs = resolve(&store, &fa, FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(views.clone())), Point::new(2, 14), Some(&idx), OverrideScope::default());
    let mut edits: Vec<(String, usize, usize)> = cs
        .rename_edits("Nested")
        .unwrap()
        .into_iter()
        .map(|(l, _)| match &l.key {
            FileKey::Path(p) => (p.file_name().unwrap().to_string_lossy().to_string(), l.span.start.row, l.span.start.column),
            FileKey::Url(u, _) => (u.to_string(), l.span.start.row, l.span.start.column),
        })
        .collect();
    edits.sort();
    // the parent clause and the annotation alike
    assert_eq!(
        edits,
        [("models.py".to_string(), 1, 10), ("views.py".to_string(), 2, 14), ("views.py".to_string(), 5, 9)]
    );
    assert!(widening_codes(&idx, &views).is_empty());
    let (defs, hover, labels) = landing(&idx, &views, Point::new(2, 14));
    assert_eq!(defs, [("models.py".to_string(), 1)], "goto-def lands on the nested class");
    assert_eq!(hover.as_deref(), Some("models.py"));
    assert_eq!(labels, [None]);
    let (defs, _, _) = landing(&idx, &views, Point::new(5, 9));
    assert_eq!(defs, [("models.py".to_string(), 1)], "and from the annotation");
}

/// A rename from a Python class's own name token, or from a local, writes
/// each site's whole token: a pack's names carry no sigil for the edit to
/// step past (`php_pack_tests::a_cpp_local_renames_whole`).
#[cfg(feature = "python")]
#[test]
fn a_python_rename_writes_whole_tokens() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let src = "class Foo:\n    pass\n\ndef helper(n):\n    total = n\n    return total\n";
    let (t, idx) = indexed("wholetokens", &[("app/__init__.py", ""), ("app/mod.py", src)]);
    let path = t.0.join("app/mod.py");
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let store = OpenDocs::new();
    let edits_from = |row: usize, column: usize| {
        let cs = resolve(&store, &fa, FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(path.clone())), Point { row, column }, Some(&idx), OverrideScope::default());
        let mut e: Vec<(usize, usize, usize)> = cs
            .rename_edits("Renamed")
            .unwrap()
            .into_iter()
            .map(|(l, text)| {
                assert_eq!(text, "Renamed");
                (l.span.start.row, l.span.start.column, l.span.end.column)
            })
            .collect();
        e.sort();
        e
    };
    assert_eq!(edits_from(0, 7), [(0, 6, 9)], "the class's own name token");
    assert_eq!(edits_from(4, 5), [(4, 4, 9), (5, 11, 16)], "a local, from its binding");
    assert_eq!(edits_from(5, 12), [(4, 4, 9), (5, 11, 16)], "a local, from a read");
}

const MEMBERS: &str = "\
class Counter:
    count = 0
    a: int
    b: int = 5
    total = count + 1
    def __init__(self, other):
        self.n = 1
        other.z = 1
        self.count += 1
    def bump(self):
        self.n = 2
        return self.n + count

c = Counter()
x = c.a
";

fn members_fa() -> FileAnalysis {
    py_in(MEMBERS, Some(&module(&["pkg", "mod"], false)))
}

/// The class's members as (name, row, is an instance slot): a class-body
/// field, or a class-owned key a receiver write declares.
fn fields_of(fa: &FileAnalysis) -> Vec<(&str, usize, bool)> {
    fa.symbols()
        .iter()
        .filter(|s| matches!(s.kind, SymKind::Field | SymKind::HashKeyDef) && s.package.as_deref() == Some("pkg.mod.Counter"))
        .map(|s| (s.name.as_str(), s.span.start.row, s.kind == SymKind::HashKeyDef))
        .collect()
}

/// A name a class body binds, annotated or assigned, is a field of the
/// class, and its hover shows the annotated type.
#[test]
fn a_class_body_binding_is_a_field_of_the_class() {
    let fa = members_fa();
    let fields = fields_of(&fa);
    for name in ["count", "a", "b", "total"] {
        assert!(fields.iter().any(|&(n, _, through)| n == name && !through), "{name} in {fields:?}");
    }
    for (at, line) in [(Point::new(2, 4), "a: int"), (Point::new(3, 4), "b: int = 5"), (Point::new(14, 6), "a: int")] {
        let hover = fa.hover_info(at, MEMBERS, None).unwrap_or_default();
        assert!(hover.contains(line) && hover.contains("*type: Numeric*"), "{at:?}: {hover}");
    }
}

/// A class-body binding's Variable twin is a bare name for the code
/// written directly in the body, and for nothing nested in it.
#[test]
fn a_class_body_binding_is_a_bare_name_in_the_body_only() {
    let fa = members_fa();
    let read = Point::new(4, 12);
    let r = fa.refs().iter().find(|r| r.span.start == read).expect("the read is a reference");
    let bound = r.resolved_symbol().map(|sid| fa.symbol(sid)).expect("the read binds");
    assert_eq!((bound.kind, bound.span.start.row), (SymKind::Variable, 1));
    let field = fa.symbol(bound.declared_with.expect("declared with its field"));
    assert_eq!((field.kind, field.package.as_deref()), (SymKind::Field, Some("pkg.mod.Counter")));
    // the method reads past the class body
    assert!(fa.resolve_variable("count", Point::new(11, 24)).is_none());
}

/// An attribute's default is one write among those out of sight, so a read
/// keeps every arm the annotation names, and what a container is said to hold.
#[test]
fn an_attribute_default_leaves_what_its_annotation_says() {
    for (attr, holds) in [
        ("a: Usr | None = None", "Usr|…"),
        ("a: int | Usr = 3", "Numeric|Usr|…"),
        ("a: list[Usr] = []", "list[Usr|…]|…"),
        ("a: dict[str, Usr] = {}", "dict[String|…, Usr|…]|…"),
    ] {
        let fa = py_in(&format!("class Usr:\n    pass\nclass H:\n    {attr}\ndef f(h: H):\n    return h.a\n"), None);
        let held = fa.sub_return_type_at_arity("f", None).expect(attr);
        assert_eq!(fa.render_type(&held), holds, "{attr}");
    }
}

/// A parameter whose default is `None` takes `None` whatever its annotation
/// says, so a test for it leaves `None`.
#[test]
fn a_parameter_that_defaults_to_none_takes_none() {
    let fa = py_in("def f(x: str = None):\n    return x\ndef g(x: str = None):\n    if x is None:\n        return x\n    return 1\ndef h(x: str = 'a'):\n    return x\n", None);
    let ret = |f: &str| fa.sub_return_type_at_arity(f, None).map(|t| fa.render_type(&t));
    assert_eq!(ret("f").as_deref(), Some("String|None"));
    assert_eq!(ret("g").as_deref(), Some("Numeric|None"), "the string is tested away");
    assert_eq!(ret("h").as_deref(), Some("String"));
}

/// The first write through a method's receiver declares an instance slot
/// on the receiver's class; later writes declare nothing, a write through
/// an untyped name declares nothing, a write of a class-body name declares
/// nothing, and the slot is no bare name.
#[test]
fn the_first_write_through_self_declares_an_instance_slot() {
    let fa = members_fa();
    let ns: Vec<_> = fields_of(&fa).into_iter().filter(|&(n, ..)| n == "n").collect();
    assert_eq!(ns, [("n", 6, true)]);
    assert!(!fa.symbols().iter().any(|s| s.name == "z"), "a write through an untyped parameter declares nothing");
    assert!(!fa.symbols().iter().any(|s| s.name == "count" && s.span.start.row != 1));
    assert!(fa.resolve_variable("n", Point::new(11, 20)).is_none());
    assert!(fa.resolve_variable("n", Point::new(12, 0)).is_none());
}

/// In-scope completion offers what a bare name can reach from the
/// cursor: the class body's names to code written directly in it, never
/// to its methods, and never a member written through `self`.
#[test]
fn in_scope_completion_follows_the_lookup_chain() {
    let fa = members_fa();
    let labels = |row: usize, column: usize| -> std::collections::HashSet<String> {
        crate::lsp::symbols::in_scope_completion(&fa, Point::new(row, column)).into_iter().map(|c| c.label).collect()
    };
    let body = labels(4, 4);
    for name in ["count", "a", "b"] {
        assert!(body.contains(name), "{name} in the class body: {body:?}");
    }
    assert!(!body.contains("n"), "a member through self is no bare name: {body:?}");
    let method = labels(11, 8);
    assert!(method.contains("self") && method.contains("c"), "{method:?}");
    for name in ["count", "a", "b", "total", "n"] {
        assert!(!method.contains(name), "{name} is the class body's, not the method's: {method:?}");
    }
}

/// A write through any receiver declares on the class the receiver is
/// typed as: an annotated parameter or local names the owner as `self`
/// does, and an untyped receiver declares nothing.
#[test]
fn a_write_through_a_typed_receiver_declares_on_its_type() {
    let src = "\
class Counter:
    pass

def reset(other: Counter, o):
    other.z = 1
    o.w = 1
    local: Counter = make()
    local.y = 1
    other.z = 2
";
    let fa = py_in(src, Some(&module(&["pkg", "mod"], false)));
    let mut fields = fields_of(&fa);
    fields.sort();
    assert_eq!(fields, [("y", 7, true), ("z", 4, true)]);
    assert!(!fa.symbols().iter().any(|s| s.name == "w"), "an untyped receiver declares nothing");
    let later = fa.refs().iter().find(|r| r.span.start == Point::new(8, 10)).expect("the later write is a reference");
    assert_eq!(later.target_name, "z");
}

/// A local typed only by its value is typed by the time slots are
/// settled: `o = Counter()` makes `o.z = 1` a write of `Counter.z`, and a
/// read through it lands there.
#[test]
fn a_write_through_a_constructed_local_declares_on_its_class() {
    let src = "\
class Counter:
    pass

o = Counter()
o.z = 1
x = o.z
";
    let fa = py_in(src, Some(&module(&["pkg", "mod"], false)));
    assert_eq!(fields_of(&fa), [("z", 4, true)]);
    let read = fa.refs().iter().find(|r| r.span.start == Point::new(5, 6)).expect("the read is a reference");
    assert_eq!(read.target_name, "z");
    #[cfg(feature = "python")]
    {
        let (t, idx) = indexed("pyvaluetyped", &[("pkg/__init__.py", ""), ("pkg/mod.py", src)]);
        let (defs, _, _) = landing(&idx, &t.0.join("pkg/mod.py"), Point::new(5, 6));
        assert_eq!(defs, [("mod.py".to_string(), 4)]);
    }
}

/// Member completion on an instance offers the class-body fields, the
/// instance fields and the methods.
#[test]
fn instance_completion_offers_every_member() {
    let fa = members_fa();
    let labels: std::collections::HashSet<String> =
        fa.complete_members_for_class("pkg.mod.Counter", None, None, false, None).into_iter().map(|c| c.label).collect();
    for name in ["a", "b", "count", "total", "n", "bump", "__init__"] {
        assert!(labels.contains(name), "{name} in {labels:?}");
    }
}

/// goto-def on a member written or read through `self` lands on the field
/// that declares it.
#[cfg(feature = "python")]
#[test]
fn a_member_through_self_lands_on_its_field() {
    let (t, idx) = indexed("pymembers", &[("pkg/__init__.py", ""), ("pkg/mod.py", MEMBERS)]);
    let path = t.0.join("pkg/mod.py");
    for (at, row) in [(Point::new(8, 14), 1), (Point::new(10, 13), 6), (Point::new(11, 20), 6), (Point::new(14, 6), 2)] {
        let (defs, _, _) = landing(&idx, &path, at);
        assert_eq!(defs, [("mod.py".to_string(), row)], "goto-def from {at:?}");
    }
}

/// A class-body binding with a value is the class's own attribute; a bare
/// annotation declares an instance's and stays unmarked.
#[test]
fn a_valued_class_body_binding_is_static() {
    use crate::model::file_analysis::SymbolFlags;
    let fa = members_fa();
    let field = |name: &str| {
        fa.symbols()
            .iter()
            .find(|s| s.kind == SymKind::Field && s.name == name)
            .unwrap_or_else(|| panic!("{name} is a field"))
    };
    for name in ["count", "b", "total"] {
        assert!(field(name).flags.contains(SymbolFlags::STATIC), "{name}");
    }
    assert!(!field("a").flags.contains(SymbolFlags::STATIC));
}

const SLOTS: &str = "\
class Counter:
    count = 0
    def __init__(self):
        self.n = 1
    def bump(self):
        self.n = 2
        self.count = 5
    b = count + 1

c = Counter()
x = c.n
y = Counter.count
";

/// Every edit a rename to `new` from `at` writes, as (row, column).
#[cfg(feature = "python")]
fn renamed_at(
    idx: &crate::index::module_index::ModuleIndex,
    path: &std::path::Path,
    at: Point,
    new: &str,
) -> Vec<(usize, usize)> {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let fa = idx.workspace_file_for_test(path).unwrap();
    let store = OpenDocs::new();
    let cs = resolve(&store, &fa, FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path.to_path_buf())), at, Some(idx), OverrideScope::default());
    let mut e: Vec<(usize, usize)> = cs
        .rename_edits(new)
        .unwrap_or_default()
        .into_iter()
        .map(|(l, text)| {
            assert_eq!(text, new);
            (l.span.start.row, l.span.start.column)
        })
        .collect();
    e.sort();
    e.dedup();
    e
}

/// A write through `self` declares one instance slot of the class — a
/// class-owned key, as Perl's `$self->{n}` — however many methods write
/// it, and none for a name the class body binds. A read through an
/// instance lands on it and a rename from any spelling moves them all.
#[cfg(feature = "python")]
#[test]
fn a_write_through_self_declares_one_class_owned_slot() {
    use crate::model::file_analysis::{HashKeyOwner, SymbolDetail};
    let (t, idx) = indexed("pyslots", &[("pkg/__init__.py", ""), ("pkg/mod.py", SLOTS)]);
    let path = t.0.join("pkg/mod.py");
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let mut members = fields_of(&fa);
    members.sort();
    assert_eq!(members, [("b", 7, false), ("count", 1, false), ("n", 3, true)]);
    let slot = fa.symbols().iter().find(|s| s.kind == SymKind::HashKeyDef).unwrap();
    assert!(matches!(
        &slot.detail,
        SymbolDetail::HashKeyDef { owner: HashKeyOwner::Class(c), .. } if c == "pkg.mod.Counter"
    ));
    for at in [Point::new(5, 13), Point::new(10, 6)] {
        let (defs, _, _) = landing(&idx, &path, at);
        assert_eq!(defs, [("mod.py".to_string(), 3)], "goto-def from {at:?}");
    }
    let all = [(3, 13), (5, 13), (10, 6)];
    assert_eq!(renamed_at(&idx, &path, Point::new(10, 6), "m"), all);
    assert_eq!(renamed_at(&idx, &path, Point::new(3, 13), "m"), all);
}

/// A class-body binding is two names from one token: the class's member
/// `Counter.count` and the bare name the body reads. Each spelling binds
/// its own, and a rename from either moves both.
#[cfg(feature = "python")]
#[test]
fn a_class_body_binding_is_a_member_and_a_bare_name_renamed_together() {
    let (t, idx) = indexed("pytwin", &[("pkg/__init__.py", ""), ("pkg/mod.py", SLOTS)]);
    let path = t.0.join("pkg/mod.py");
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let read = fa.refs().iter().find(|r| r.span.start == Point::new(7, 8)).expect("the body read is a reference");
    assert_eq!(read.resolved_symbol().map(|sid| fa.symbol(sid).kind), Some(SymKind::Variable));
    for at in [Point::new(7, 8), Point::new(11, 12), Point::new(6, 13)] {
        let (defs, _, _) = landing(&idx, &path, at);
        assert_eq!(defs, [("mod.py".to_string(), 1)], "goto-def from {at:?}");
    }
    let all = [(1, 4), (6, 13), (7, 8), (11, 12)];
    for at in [Point::new(1, 4), Point::new(7, 8), Point::new(11, 12)] {
        assert_eq!(renamed_at(&idx, &path, at, "total"), all, "rename from {at:?}");
    }
}

/// A subclass reaches its base's class-body binding as the same group,
/// across files: a rename from the subclass's read moves the member and
/// the bare name the base's body reads.
#[cfg(feature = "python")]
#[test]
fn an_inherited_class_body_binding_renames_as_one_group_across_files() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let base = "\
class Base:
    count = 0
    double = count * 2
";
    let sub = "\
from pkg.base import Base

class Sub(Base):
    def go(self):
        n = self.count
        return n
";
    let (t, idx) = indexed("pyinherit", &[("pkg/__init__.py", ""), ("pkg/base.py", base), ("pkg/sub.py", sub)]);
    let edits = |file: &str, at: Point| {
        let path = t.0.join(file);
        let fa = idx.workspace_file_for_test(&path).unwrap();
        let store = OpenDocs::new();
        let cs = resolve(&store, &fa, FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path.clone())), at, Some(&idx), OverrideScope::default());
        let mut e: Vec<(String, usize, usize)> = cs
            .rename_edits("total")
            .unwrap_or_default()
            .into_iter()
            .map(|(l, _)| {
                let name = match &l.key {
                    FileKey::Path(p) => p.file_name().unwrap().to_string_lossy().to_string(),
                    FileKey::Url(u, _) => u.to_string(),
                };
                (name, l.span.start.row, l.span.start.column)
            })
            .collect();
        e.sort();
        e.dedup();
        e
    };
    let all = [("base.py".to_string(), 1, 4), ("base.py".to_string(), 2, 13), ("sub.py".to_string(), 4, 17)];
    assert_eq!(edits("pkg/sub.py", Point::new(4, 17)), all, "from the subclass's read");
    assert_eq!(edits("pkg/base.py", Point::new(2, 13)), all, "from the base's body read");
}

/// A subclass's write of a name its base declares — by a class-body
/// binding or a slot of its own — is a use of the base's member.
#[test]
fn a_write_of_an_inherited_name_declares_no_slot() {
    let src = "\
class Base:
    n = 0
    def __init__(self):
        self.k = 1
class Sub(Base):
    def go(self):
        self.n = 1
        self.k = 2
        self.m = 3
";
    let fa = py_in(src, Some(&module(&["pkg", "mod"], false)));
    let mut slots: Vec<(&str, Option<&str>)> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::HashKeyDef)
        .map(|s| (s.name.as_str(), s.package.as_deref()))
        .collect();
    slots.sort();
    assert_eq!(slots, [("k", Some("pkg.mod.Base")), ("m", Some("pkg.mod.Sub"))]);
}

/// Member completion after `obj.` offers the instance's slots alongside
/// the class's fields and methods.
#[cfg(feature = "python")]
#[test]
fn completion_after_an_instance_offers_slots_and_members() {
    let src = "\
class Counter:
    count = 0
    def __init__(self):
        self.n = 1
    def bump(self):
        pass

def f(c: Counter):
    c.
";
    let (t, idx) = indexed("pycomplete", &[("pkg/__init__.py", ""), ("pkg/mod.py", src)]);
    let path = t.0.join("pkg/mod.py");
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_python::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let store = crate::index::open_docs::OpenDocs::new();
    let (items, _) =
        crate::lsp::backend::pack_completion(&store, &fa, src, &tree, Point::new(8, 6), "python", Some(&crate::util::canonical_path::CanonicalPath::resolve(path.clone())), &idx, None, crate::lsp::symbols::MethodTypes::InList);
    let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
    for name in ["n", "count", "bump", "__init__"] {
        assert!(labels.contains(&name), "{name} in {labels:?}");
    }
    assert_eq!(labels.iter().filter(|&&l| l == "count").count(), 1, "one entry per member: {labels:?}");
}

/// A member read that is the last token of a body is still a member
/// read: a def's node ends there, its name does not.
#[test]
fn a_member_read_ending_a_body_is_a_member_read() {
    use crate::model::file_analysis::RefKind;
    let src = "\
class A:
    def go(self):
        return self.count
    def put(self):
        y = self.count
    n = A.count

def f(o):
    return o.count
";
    let fa = py_in(src, Some(&module(&["pkg", "mod"], false)));
    let mut reads: Vec<(usize, bool)> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "count")
        .map(|r| (r.span.start.row, matches!(r.kind, RefKind::FieldAccess { .. })))
        .collect();
    reads.sort();
    assert_eq!(reads, [(2, true), (4, true), (5, true), (8, true)]);
}

/// A write through `self` states the slot's value: a read of the slot,
/// in a method above the write, through a subclass in another file, or
/// on an annotated instance in a third, has the written value's type.
#[cfg(feature = "python")]
#[test]
fn a_slot_write_states_the_slots_value() {
    let holder = "\
class Widget:
    def spin(self):
        return 1

class Holder:
    def early(self):
        return self.made.spin()
    def __init__(self):
        self.made = Widget()
";
    let child = "\
from pkg.holder import Holder

class Child(Holder):
    def go(self):
        return self.made.spin()
";
    let main = "\
from pkg.holder import Holder

def f(h: Holder):
    return h.made.spin()
";
    let (t, idx) = indexed("pyslotvalue", &[
        ("pkg/__init__.py", ""),
        ("pkg/holder.py", holder),
        ("pkg/child.py", child),
        ("pkg/main.py", main),
    ]);
    for (file, at) in [("pkg/holder.py", Point::new(6, 25)), ("pkg/child.py", Point::new(4, 25)), ("pkg/main.py", Point::new(3, 18))] {
        let (defs, _, _) = landing(&idx, &t.0.join(file), at);
        assert_eq!(defs, [("holder.py".to_string(), 1)], "goto-def on spin in {file}");
    }
}

/// A write to a member is an assignment to it, through any receiver: a
/// declared attribute keeps its annotation over what is written to it,
/// and an undeclared one whose writes disagree on the class is either.
#[cfg(feature = "python")]
#[test]
fn a_member_write_is_an_assignment_to_the_member() {
    let src = "\
class Widget:
    def spin(self):
        return 1

class Gadget:
    def spin(self):
        return 2

class Holder:
    made: Widget
    def __init__(self):
        self.made = Gadget()
        self.either = Widget()
    def swap(self):
        self.either = Gadget()
    def go(self):
        return self.made.spin()
    def maybe(self):
        return self.either.spin()

def fill(h: Holder):
    h.kept = Gadget()

def use(h: Holder):
    return h.kept.spin()

class Outer:
    def __init__(self):
        self.inner = Holder()
    def fill(self):
        self.inner.deep = Gadget()
    def go(self):
        return self.inner.deep.spin()
";
    let (t, idx) = indexed("pymemberwrite", &[("pkg/__init__.py", ""), ("pkg/mod.py", src)]);
    let path = t.0.join("pkg/mod.py");
    let (defs, _, _) = landing(&idx, &path, Point::new(16, 25));
    assert_eq!(defs, [("mod.py".to_string(), 1)], "the annotation governs `made`");
    let (defs, _, _) = landing(&idx, &path, Point::new(18, 27));
    assert_eq!(
        defs,
        [("mod.py".to_string(), 5), ("mod.py".to_string(), 1)],
        "`either` is written a Widget and a Gadget, so it dispatches on both",
    );
    let (defs, _, _) = landing(&idx, &path, Point::new(24, 18));
    assert_eq!(defs, [("mod.py".to_string(), 5)], "a write through a parameter states the value");
    let (defs, _, _) = landing(&idx, &path, Point::new(32, 32));
    assert_eq!(defs, [("mod.py".to_string(), 5)], "a nested write states the value");
}

/// A call is typed by what its callee returns: the `-> T` it declares,
/// spelled through the def's own imports, else every `return` agreeing,
/// in the defining file and from another one.
#[cfg(feature = "python")]
#[test]
fn a_call_is_typed_by_its_callees_return() {
    let lib = "\
from pkg.widgets import Widget

class Gadget:
    def spin(self):
        return 2

def make():
    return Gadget()

def declared() -> Widget:
    return build()

def nothing() -> None:
    pass

g = make()
g.spin()
";
    let widgets = "\
class Widget:
    def spin(self):
        return 1
";
    let main = "\
from pkg.lib import make, declared

def f():
    make().spin()
    declared().spin()
";
    let (t, idx) = indexed("pyreturns", &[
        ("pkg/__init__.py", ""),
        ("pkg/widgets.py", widgets),
        ("pkg/lib.py", lib),
        ("pkg/main.py", main),
    ]);
    for (file, at, home) in [
        ("pkg/lib.py", Point::new(16, 2), ("lib.py", 3)),
        ("pkg/main.py", Point::new(3, 11), ("lib.py", 3)),
        ("pkg/main.py", Point::new(4, 15), ("widgets.py", 1)),
    ] {
        let (defs, _, _) = landing(&idx, &t.0.join(file), at);
        assert_eq!(defs, [(home.0.to_string(), home.1)], "goto-def on spin in {file} at {at:?}");
    }
    let fa = idx.workspace_file_for_test(&t.0.join("pkg/lib.py")).unwrap();
    assert_eq!(fa.sub_return_type_at_arity("nothing", Some(0)), None, "`-> None` names no class");
}

/// A def that yields returns a generator, the class `Generator` names
/// imported from `typing`, whatever its `return` says; a nested def's or
/// a lambda's `yield` is its own, and a declared return answers first.
#[cfg(feature = "python")]
#[test]
fn a_def_that_yields_returns_a_generator() {
    let fa = py_in(
        "\
from typing import Generator

class Widget:
    pass

def gen():
    yield 1
    return Widget()

def delegates():
    yield from [1, 2]

def outer():
    def inner():
        yield 1
    f = lambda: (yield)
    return Widget()

def declared() -> Widget:
    yield 1

def spelled() -> Generator:
    return make()
",
        None,
    );
    let ret = |f: &str| fa.sub_return_type_at_arity(f, Some(0));
    let generator = ret("spelled");
    assert_eq!(generator, Some(InferredType::ClassName("typing.Generator".into())));
    assert_eq!(ret("gen"), generator, "a `return` beside a `yield` types nothing");
    assert_eq!(ret("delegates"), generator, "`yield from`");
    assert_eq!(ret("inner"), generator, "a nested def");
    let widget = Some(InferredType::ClassName(ObjectOf::exactly("Widget")));
    assert_eq!(ret("outer"), widget, "the nested def and the lambda yield, not the def");
    assert_eq!(ret("declared"), Some(InferredType::ClassName("Widget".into())), "a declared return answers first");
}

/// Calling a class another file declares constructs it: the call is an
/// instance of the class its spelling names through the file's imports,
/// whether the call is assigned, chained, or returned by a def.
#[cfg(feature = "python")]
#[test]
fn calling_a_class_from_another_file_constructs_it() {
    let widgets = "\
class Widget:
    def spin(self):
        return 1

class Holder:
    def __init__(self):
        self.made = Widget()
";
    let main = "\
from pkg.widgets import Widget, Holder

w = Widget()
w.spin()
Widget().spin()
Holder().made.spin()

def make():
    return Widget()

make().spin()
";
    let (t, idx) = indexed("pyclasscall", &[
        ("pkg/__init__.py", ""),
        ("pkg/widgets.py", widgets),
        ("pkg/main.py", main),
    ]);
    let path = t.0.join("pkg/main.py");
    for at in [Point::new(3, 2), Point::new(4, 9), Point::new(5, 14), Point::new(10, 7)] {
        let (defs, _, _) = landing(&idx, &path, at);
        assert_eq!(defs, [("widgets.py".to_string(), 1)], "goto-def on spin at {at:?}");
    }
}

/// An assignment's left side is written: `self.n = 0` and `self.n += 1`
/// write the member, and a read of it stays a read.
#[test]
fn a_member_an_assignment_writes_is_a_write() {
    use crate::model::file_analysis::{AccessKind, RefKind};
    let fa = py_in(
        "class C:
    def __init__(self):
        self.n = 0
    def bump(self):
        self.n += 1
        return self.n
",
        None,
    );
    let n: Vec<(usize, AccessKind)> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::FieldAccess { .. }) && r.target_name == "n")
        .map(|r| (r.span.start.row, r.access))
        .collect();
    assert_eq!(n, [(2, AccessKind::Write), (4, AccessKind::Write), (5, AccessKind::Read)]);
}

/// A write lands once the assignment has read what it reads, and replaces
/// what the variable held: `n = n.nxt` reads the old `n`, and after
/// `x = {}` the variable is no longer the `Foo` it was.
#[test]
fn a_write_replaces_the_value_after_its_right_side_is_read() {
    let src = "class Foo:
    nxt: Foo
def f():
    x = Foo()
    x = {}
    n = Foo()
    n = n.nxt
    return x
";
    let fa = py_in(src, None);
    let foo = Some(InferredType::ClassName("Foo".into()));
    assert_ne!(fa.inferred_type_via_bag("x", Point::new(7, 11)), foo, "the later write replaces it");
    assert_eq!(fa.inferred_type_via_bag("n", Point::new(7, 4)), foo, "the right side read the old `n`");
}

/// A variable is the function's it is assigned in: the first write
/// declares it, and every later write and every read is that one variable.
/// A nested function that assigns the name makes its own, and reads the
/// one around it until it does.
#[test]
fn a_variable_is_one_across_its_writes_in_its_function() {
    use crate::model::file_analysis::{RefKind, SymKind};
    let fa = py_in(
        "x = 0
def f():
    x = 1
    if x:
        x = 2
    def g():
        return x
    def h():
        x = 3
        return x
    return x
",
        None,
    );
    let decls: Vec<(usize, usize)> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Variable && s.name == "x")
        .map(|s| (s.selection_span.start.row, s.selection_span.start.column))
        .collect();
    assert_eq!(decls, [(0, 0), (2, 4), (8, 8)], "the module's, f's and h's");
    let decl_row = |r: &crate::model::file_analysis::Ref| {
        r.resolved_symbol().map(|sid| fa.symbol(sid).selection_span.start.row)
    };
    let mut uses: Vec<(usize, Option<usize>)> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::Variable) && r.target_name == "x")
        .map(|r| (r.span.start.row, decl_row(r)))
        .collect();
    uses.sort();
    assert_eq!(
        uses,
        [(3, Some(2)), (4, Some(2)), (6, Some(2)), (9, Some(8)), (10, Some(2))],
        "the write in a branch, g's read and f's return are f's; h's are h's"
    );
}

/// `__init__` is the constructor by its flag, so a class that declares
/// none constructs through the one it inherits; a module-level function
/// of that name is no constructor.
#[test]
fn init_is_the_constructor_a_class_inherits() {
    let m = module(&["app"], false);
    let fa = py_in(
        "class Base:\n    def __init__(self, n):\n        pass\nclass Kid(Base):\n    pass\nclass Deco:\n    @staticmethod\n    def __init__(self):\n        pass\ndef __init__():\n    pass\n",
        Some(&m),
    );
    let flagged: Vec<(usize, bool)> = fa
        .symbols()
        .iter()
        .filter(|s| s.name == "__init__")
        .map(|s| (s.selection_span.start.row, s.is_constructor()))
        .collect();
    assert_eq!(flagged, [(1, true), (7, true), (9, false)]);
    assert_eq!(fa.constructor_of("app.Kid", None), Some(("app.Base".to_string(), "__init__".to_string())));
    assert_eq!(fa.constructor_of("app.Deco", None), Some(("app.Deco".to_string(), "__init__".to_string())));
}

/// A name `from m import` binds is a reference to the def it names, pinned
/// as a call to it is, but its kind says it is an import: it calls
/// nothing, so no call lane reads it and it never constructs the class
/// it names.
#[test]
fn an_imported_name_is_its_own_kind_pinned_like_a_call() {
    use crate::model::file_analysis::RefKind;
    let m = module(&["app"], false);
    let fa = py_in("from lib.model import Model
m = Model()
", Some(&m));
    let sites: Vec<(usize, bool, Option<&str>)> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "Model" && matches!(r.kind, RefKind::FunctionCall | RefKind::ImportedName))
        .map(|r| (r.span.start.row, matches!(r.kind, RefKind::FunctionCall), r.resolved_package()))
        .collect();
    assert_eq!(sites.iter().map(|&(row, call, _)| (row, call)).collect::<Vec<_>>(), [(0, false), (1, true)]);
    assert_eq!(sites[0].2, sites[1].2, "the import is pinned as the call is");
}

/// A receiver expression is typed by its value, never read as a class
/// spelling: `self.either` (written two classes) is either class,
/// `self.unknown` (never written) types nothing, and a class name read
/// still types the class.
#[cfg(feature = "python")]
#[test]
fn an_attribute_receiver_is_no_class_spelling() {
    let src = "\
class Widget:
    def spin(self):
        return 1

class Gadget:
    def spin(self):
        return 2

class Holder:
    def __init__(self):
        self.either = Widget()
    def swap(self):
        self.either = Gadget()
    def maybe(self):
        return self.either.spin()
    def gone(self):
        return self.unknown.spin()

def make():
    return Widget.spin(Widget())
";
    let (t, idx) = indexed("pyattrrecv", &[("pkg/__init__.py", ""), ("pkg/mod.py", src)]);
    let path = t.0.join("pkg/mod.py");
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let recv = |at: Point| fa.method_call_invocant_type(fa.ref_at(at).unwrap(), Some(&idx));
    let either = recv(Point::new(14, 27)).expect("a slot written two classes");
    let mut classes: Vec<String> =
        either.receiver_arms().iter().filter_map(|a| a.class_name().map(str::to_string)).collect();
    classes.sort();
    assert_eq!(classes, ["pkg.mod.Gadget", "pkg.mod.Widget"], "a slot written two classes is either");
    assert_eq!(recv(Point::new(16, 28)), None, "a slot never written");
    assert_eq!(
        recv(Point::new(19, 18)).and_then(|t| t.class_name().map(str::to_string)).as_deref(),
        Some("pkg.mod.Widget"),
        "a class name read",
    );
}

/// A method's receiver is its first parameter, whatever it is called; a
/// `@staticmethod` and a free function have none, whatever theirs is.
#[cfg(feature = "python")]
#[test]
fn a_receiver_is_a_methods_first_parameter_by_position() {
    let src = "\
class A:
    def m(this, y):
        return this
    @staticmethod
    def s(self):
        return self
    @classmethod
    def c(klass: \"A\"):
        return klass

def f(self):
    return self
";
    let fa = py_in(src, None);
    let receiver = |name: &str, row: usize| {
        fa.symbols()
            .iter()
            .find(|s| s.name == name && s.selection_span.start.row == row)
            .unwrap_or_else(|| panic!("{name} at {row}"))
            .flags
            .contains(crate::model::file_analysis::SymbolFlags::RECEIVER)
    };
    assert!(receiver("this", 1));
    assert!(!receiver("y", 1));
    assert!(!receiver("self", 4), "a staticmethod has no receiver");
    assert!(receiver("klass", 7));
    assert!(!receiver("self", 10), "a free function has no receiver");
    assert_eq!(fa.inferred_type_via_bag("this", Point::new(2, 15)), Some(InferredType::ClassName("A".into())));
    assert_eq!(fa.inferred_type_via_bag("self", Point::new(11, 11)), None);
}

#[test]
fn a_member_receiver_down_to_a_variable_is_its_place() {
    use crate::model::file_analysis::{Binding, PathStep, Place, RefKind};
    // Only a place a narrowing gives a value rides on its receiver.
    let fa = py_in(
        "class B:\n    pass\nclass A:\n    def go(self):\n        if isinstance(self.a.b, B):\n            self.a.b.run()\n        f().x.run()\n        if isinstance(self.c, B):\n            self.c.run()\n        self.d.run()\n",
        None,
    );
    let me = fa.symbols().iter().find(|s| s.name == "self" && s.kind == SymKind::Variable).expect("self param").id;
    let places: Vec<Option<Place>> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "run" && matches!(r.kind, RefKind::MethodCall { .. }))
        .map(|r| r.member_site().unwrap().invocant.place().cloned())
        .collect();
    let member = |m: &str| PathStep::Member(m.to_string());
    assert_eq!(
        places,
        vec![
            Some(Place { root: Binding::Lexical(me), path: vec![member("a"), member("b")] }),
            None,
            Some(Place { root: Binding::Lexical(me), path: vec![member("c")] }),
            None,
        ],
        "a value-rooted receiver is no place, and an unnarrowed one carries none"
    );
}

/// The class each `run()` call's receiver types as, by row.
fn run_receivers(src: &str) -> Vec<(usize, Option<String>)> {
    use crate::model::file_analysis::RefKind;
    let fa = py_in(src, None);
    let mut out: Vec<(usize, Option<String>)> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "run" && matches!(r.kind, RefKind::MethodCall { .. }))
        .map(|r| {
            let t = fa.method_call_invocant_type(r, None);
            (r.span.start.row, t.and_then(|t| t.class_name().map(str::to_string)))
        })
        .collect();
    out.sort();
    out
}

#[test]
fn an_augmented_assignment_or_del_ends_a_member_narrowing() {
    let src = "\
class Foo:
    def run(self):
        pass
class A:
    def go(self):
        if isinstance(self.pet, Foo):
            self.pet.run()
            self.pet += 1
            self.pet.run()
    def stop(self):
        if isinstance(self.pet, Foo):
            del self.pet
            self.pet.run()
    def both(self):
        if isinstance(self.pet, Foo):
            del self.other, self.pet
            self.pet.run()
";
    assert_eq!(run_receivers(src), vec![(6, Some("Foo".to_string())), (8, None), (12, None), (16, None)]);
}

#[test]
fn two_isinstance_tests_prove_both_classes() {
    let src = "\
class R:
    def read_it(self):
        return 1
class W:
    def write_it(self):
        return 'a'
def f(x):
    if isinstance(x, R) and isinstance(x, W):
        a = x.read_it()
        b = x.write_it()
        print(x, a, b)
";
    let fa = py_in(src, None);
    let read = |v: &str| fa.inferred_type_via_bag(v, Point::new(10, 8)).as_ref().map(crate::model::file_analysis::format_inferred_type);
    assert_eq!(read("x").as_deref(), Some("R&W"));
    assert_eq!(read("a").as_deref(), Some("Numeric"));
    assert_eq!(read("b").as_deref(), Some("String"));
}

#[test]
fn an_augmented_assignment_or_del_ends_a_variable_narrowing() {
    // A variable and a member end the same way. The rebind ends only what a
    // guard proved: a declared value (`y = Foo()`) still stands, and an
    // unnarrowed `x` answers as the untyped parameter in `k` does.
    let src = "\
class Foo:
    def run(self):
        pass
def f(x):
    if isinstance(x, Foo):
        x.run()
        x += 1
        x.run()
def g(x):
    if isinstance(x, Foo):
        del x
        x.run()
def k(x):
    x.run()
def h():
    y = Foo()
    y.run()
    y += 1
    y.run()
";
    let receivers = run_receivers(src);
    let untyped = receivers.iter().find(|(row, _)| *row == 13).unwrap().1.clone();
    let foo = Some("Foo".to_string());
    assert_eq!(
        receivers,
        vec![(5, foo.clone()), (7, untyped.clone()), (11, untyped.clone()), (13, untyped), (16, foo.clone()), (18, foo)]
    );
}

#[test]
fn isinstance_narrows_a_member_until_it_is_disturbed() {
    let src = "\
class Foo:
    def run(self):
        pass
class A:
    def go(self):
        if isinstance(self.pet, Foo):
            self.pet.run()
            self.other = 1
            self.pet.run()
            self.pet = make()
            self.pet.run()
        self.pet.run()
    def stop(self):
        if isinstance(self.pet, Foo):
            self.reset()
            self.pet.run()
";
    let foo = Some("Foo".to_string());
    assert_eq!(
        run_receivers(src),
        vec![(6, foo.clone()), (8, foo), (10, None), (11, None), (15, None)],
        "a sibling write leaves the narrowing; a write to the member, the arm's end, and the receiver handed \
         whole to a call end it"
    );
}

/// A return arm that reads a member no write types is `Unknown`, and
/// `Unknown` leaves the join open: `ev` keeps `Ref` (one arm returns
/// `self`) as a possibility, never as the whole answer.
#[test]
fn an_untyped_member_read_leaves_a_return_join_open() {
    let src = "class Ref:\n    def __init__(self, f):\n        self.v = f()\n\n    def ev(self, x):\n        if x:\n            return self\n        return self.v\n\n\nr = Ref(len).ev(1)\n";
    let fa = py_in(src, None);
    assert_eq!(
        fa.inferred_type_via_bag("r", Point { row: 11, column: 0 }),
        Some(InferredType::Open(Box::new(InferredType::ClassName(ObjectOf::exactly("Ref"))), Beside::Anything))
    );
}

/// A local is offered below its first write in the body that writes it; a
/// function reads a module global it runs after, so it is offered there
/// wherever the global is written.
#[test]
fn a_local_is_offered_below_its_first_write() {
    let src = "\
def f():

    early = 1

    late = 2

def g():
    pass

LIMIT = 3
";
    let fa = py_in(src, Some(&module(&["pkg", "mod"], false)));
    let offered = |row: usize, column: usize| -> Vec<String> {
        let mut out: Vec<String> = crate::lsp::symbols::in_scope_completion(&fa, Point::new(row, column))
            .into_iter()
            .map(|c| c.label)
            .filter(|l| ["early", "late", "LIMIT"].contains(&l.as_str()))
            .collect();
        out.sort();
        out
    };
    assert_eq!(offered(1, 4), ["LIMIT"], "above the first writes");
    assert_eq!(offered(3, 4), ["LIMIT", "early"]);
    assert_eq!(offered(7, 4), ["LIMIT"], "a function reads the module global it runs after");
    assert!(offered(9, 0).is_empty(), "module code above the global's write");
}

/// A local first written further down a loop's body is in force at the
/// body's top on every pass after the first, so it is offered there.
#[test]
fn a_loop_carried_local_is_offered_above_its_write() {
    let src = "\
def f(xs):
    for i in xs:
        print(i)

        acc = i

def g():
    print(1)

    late = 2
";
    let fa = py_in(src, Some(&module(&["pkg", "mod"], false)));
    let offered = |row: usize| -> Vec<String> {
        crate::lsp::symbols::in_scope_completion(&fa, Point::new(row, 8))
            .into_iter()
            .map(|c| c.label)
            .filter(|l| ["acc", "late"].contains(&l.as_str()))
            .collect()
    };
    assert_eq!(offered(3), ["acc"], "a later pass reaches it");
    assert!(offered(8).is_empty(), "no loop carries a local above its write");
}

/// A loop's head is what enters it or what a pass leaves; past it, what
/// its failed test (through its `else`) or a `break` leaves.
#[test]
fn a_loop_joins_its_entry_its_passes_and_its_exits() {
    let src = "\
class A:
    pass
class B:
    pass
def f(c, xs):
    x = A()
    while c:
        u = x
        x = B()
    v = x
    y = A()
    for i in xs:
        if c:
            y = B()
            break
    else:
        w = y
    z = y
";
    let fa = py_in(src, None);
    let a = InferredType::ClassName(ObjectOf::exactly("A"));
    let b = InferredType::ClassName(ObjectOf::exactly("B"));
    let both = crate::model::file_analysis::join_all(&[a.clone(), b.clone()], &crate::model::file_analysis::Unordered);
    let at = |n: &str, row| fa.inferred_type_via_bag(n, Point::new(row, 12));
    assert_eq!(at("x", 7), both, "a later pass reads the body's write");
    assert_eq!(at("x", 9), both, "past the loop: either");
    assert_eq!(at("y", 16), Some(a), "the `else` runs only where no `break` left");
    assert_eq!(fa.inferred_type_via_bag("y", Point::new(17, 8)), both, "past it: the `else`, or the `break`");
}

/// `x0 = A()` then `x{i+1} = x{i}.add()`: each call's receiver flows
/// through every call before it.
fn python_chain(links: usize) -> String {
    let mut src = String::from("class A:\n    def add(self):\n        return self\n\ndef f():\n    x0 = A()\n");
    for i in 0..links {
        src.push_str(&format!("    x{} = x{i}.add()\n", i + 1));
    }
    src
}

/// Every call on a flow chain past the registry's depth cap has a receiver,
/// even asked last first: an answer cut short is asked again with the chain
/// before it answered (`TODO(chain-depth-cap)`).
#[test]
fn every_call_on_a_long_chain_gets_a_receiver() {
    let fa = py_in(&python_chain(300), None);
    let _pass = fa.query_pass(None);
    let receivers: Vec<Option<String>> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "add" && r.member_site().is_some())
        .rev()
        .map(|r| fa.member_target(r, None).map(|t| t.invocant_class().to_string()))
        .collect();
    assert_eq!(receivers.len(), 300);
    let lost = receivers.iter().filter(|c| c.as_deref() != Some("A")).count();
    assert_eq!(lost, 0, "{lost} of 300 calls have no receiver");
}

/// Deterministic cost pin for reading every receiver: a chain twice as long
/// costs about twice as much; re-walking the prefix per call would be four
/// times.
#[test]
fn reading_every_receiver_reduces_each_link_once() {
    let cost = |links| {
        let src = python_chain(links);
        let before = crate::model::witnesses::query_rec_bodies();
        py_in(&src, None).resolve_every_receiver(None);
        crate::model::witnesses::query_rec_bodies() - before
    };
    let (short, long) = (cost(60), cost(120));
    assert!(long < short * 3, "60 links reduced {short} attachments, 120 reduced {long}: superlinear");
}

/// A name's hover at its write is the value that write gives: the write
/// lands once its right side is read, after the cursor on its left. A
/// method's hover names its class and what it returns.
#[cfg(feature = "python")]
#[test]
fn a_write_hovers_the_value_it_writes() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let src = "class Foo:\n    def me(self):\n        return self\n\nclass Bar:\n    pass\n\nf = Foo()\nf = Bar()\ng = f\n";
    let (t, idx) = indexed("write-hover", &[("m.py", src)]);
    let path = t.0.join("m.py");
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let store = OpenDocs::new();
    let hover = |at: Point| {
        let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path.clone()));
        let cs = resolve(&store, &fa, key, at, Some(&idx), OverrideScope::default()).with_source(src);
        crate::lsp::symbols::pack_hover_markdown(&cs, "python").unwrap_or_default()
    };
    assert!(hover(Point::new(7, 0)).contains("\nf: m.Foo\n"), "{}", hover(Point::new(7, 0)));
    assert!(hover(Point::new(8, 0)).contains("\nf: m.Bar\n"), "{}", hover(Point::new(8, 0)));
    assert!(hover(Point::new(9, 4)).contains("\nf: m.Bar\n"), "{}", hover(Point::new(9, 4)));
    let me = hover(Point::new(1, 8));
    assert!(me.ends_with("*method*\n\n*class m.Foo*\n\n*returns: m.Foo, its receiver `self`*"), "{me}");
}

/// A parameter a call can pass by name hovers as the parameter: at its
/// declaration, where the body reads it, and at a call's label, in its own
/// file or another. A label shows what the call passes, whatever the body
/// writes to the parameter later.
#[cfg(feature = "python")]
#[test]
fn a_parameter_passable_by_name_hovers_its_type() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let lib = "def d(n: int):\n    n\n    n = 's'\n    d(n=2)\n    return n\n\nf = lambda z: z\n";
    let app = "from lib import d\nd(n=1)\n";
    let (t, idx) = indexed("param-hover", &[("lib.py", lib), ("app.py", app)]);
    let store = OpenDocs::new();
    let hover = |file: &str, src: &str, row: usize, column: usize| {
        let path = t.0.join(file);
        let fa = idx.workspace_file_for_test(&path).unwrap();
        let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path));
        let cs = resolve(&store, &fa, key, Point::new(row, column), Some(&idx), OverrideScope::default()).with_source(src);
        crate::lsp::symbols::pack_hover_markdown(&cs, "python").unwrap_or_default()
    };
    let shows = |ty: &str| format!("```python\nn: {ty}\n```\n\n*variable*");
    assert_eq!(hover("lib.py", lib, 0, 6), shows("Numeric"), "the declaration");
    assert_eq!(hover("lib.py", lib, 1, 4), shows("Numeric"), "a read");
    assert_eq!(hover("lib.py", lib, 4, 11), shows("String"), "a read past the write");
    assert_eq!(hover("lib.py", lib, 3, 6), shows("Numeric"), "a label past the write");
    assert_eq!(hover("app.py", app, 1, 2), format!("{}\n\n— `lib.py`", shows("Numeric")), "another file's label");
    assert_eq!(hover("lib.py", lib, 6, 11), "```python\nf = lambda z: z\n```\n\n*variable*", "an untyped one");
}

/// Past an `if`, a variable a branch rebinds holds what every path leaves
/// it: each arm's write, and, where no arm runs, what it held before. An
/// arm's write is no other arm's, and a path that leaves the variable
/// unbound reaches no read of it.
#[test]
fn a_branch_joins_what_its_arms_leave() {
    let src = "\
class A:
    pass
class B:
    pass
def f(c, d):
    x = A()
    if c:
        x = B()
    y = x
    if c:
        z = A()
    elif d:
        z = B()
    else:
        z = A()
    w = z
    if c:
        if d:
            x = B()
    v = x
    if c:
        q = B()
    else:
        pass
    r = q
    s = A()
    if c:
        s = B()
    elif d:
        pass
    t = s
";
    let fa = py_in(src, None);
    let a = InferredType::ClassName(ObjectOf::exactly("A"));
    let b = InferredType::ClassName(ObjectOf::exactly("B"));
    let both = crate::model::file_analysis::join_all(&[a.clone(), b.clone()], &crate::model::file_analysis::Unordered);
    let at = |n: &str, row| fa.inferred_type_via_bag(n, Point::new(row, 8));
    assert_eq!(at("x", 8), both, "a write in the arm, the value before where it does not run");
    assert_eq!(at("z", 15), both, "an `elif` chain joins every clause");
    assert_eq!(at("x", 19), both, "a nested branch joins through the arm it closes");
    assert_eq!(at("q", 24), Some(b.clone()), "the path that never binds `q` reads nothing");
    assert_eq!(at("s", 30), both, "a chain with no `else` runs none of its arms");
    let sibling = py_in("class A:\n    pass\nclass B:\n    pass\ndef f(c):\n    x = A()\n    if c:\n        x = B()\n        u = x\n    else:\n        u = x\n", None);
    let at = |row| sibling.inferred_type_via_bag("x", Point::new(row, 12));
    assert_eq!(at(8), Some(b), "inside the arm, its own write");
    assert_eq!(at(10), Some(a), "a sibling arm starts from the value entering the branch");
    // Both ways of the inner `if` write; the outer one, which ends with it, skips it.
    let nested = py_in("class A:\n    pass\nclass B:\n    pass\ndef f(c, d):\n    x = A()\n    if c:\n        if d:\n            x = B()\n        else:\n            x = B()\n    y = x\n", None);
    assert_eq!(nested.inferred_type_via_bag("x", Point::new(11, 8)), both, "the outer branch joins where both end");
}

/// A read inside a loop that reaches the loop's own recurrence (`req` is
/// last pass's copy) closes the cycle above the head join; the recurring arm
/// still drops out, so the head reads the entering type.
#[test]
fn a_recurrence_asked_from_inside_the_loop_drops_out() {
    let src = "class PreparedRequest:\n    def copy(self) -> \"PreparedRequest\":\n        return PreparedRequest()\n\ndef resolve(req: PreparedRequest, url):\n    while url:\n        prepared_request = req.copy()\n        h = prepared_request\n        req = prepared_request\n    return req\n";
    let fa = py_in(src, None);
    assert_eq!(fa.inferred_type_via_bag("prepared_request", Point::new(7, 12)), Some(InferredType::ClassName(ObjectOf::exactly("PreparedRequest"))));
}

/// A `for` binds its target afresh each pass: what the body wrote to it last
/// pass never reaches the next.
#[test]
fn a_for_target_is_bound_each_pass() {
    let src = "def f(pairs, c):\n    for k, vs in pairs:\n        print(vs)\n        if c:\n            vs = [vs]\n";
    let fa = py_in(src, None);
    let t = fa.inferred_type_via_bag("vs", Point::new(2, 14));
    assert!(!matches!(t, Some(InferredType::ArrayRef)), "last pass's write is gone: {t:?}");
}

/// Past a `try`, a variable holds what the body (or its `else`) leaves it
/// or what an `except` does; a `finally` write is what comes past.
#[test]
fn a_try_joins_its_body_and_its_handlers() {
    let src = "\
class A:
    pass
class B:
    pass
class C:
    pass
def f():
    x = A()
    try:
        x = B()
        g()
    except E:
        x = C()
    y = x
    z = A()
    try:
        g()
    except E:
        pass
    else:
        z = B()
    w = z
    s = A()
    try:
        s = B()
    finally:
        s = C()
    t = s
";
    let fa = py_in(src, None);
    let two = |a: &str, b: &str| {
        crate::model::file_analysis::join_all(
            &[a, b].map(|c| InferredType::ClassName(ObjectOf::exactly(c))),
            &crate::model::file_analysis::Unordered,
        )
    };
    let at = |n: &str, row| fa.inferred_type_via_bag(n, Point::new(row, 8));
    assert_eq!(at("x", 13), two("B", "C"), "the body's end or the handler's");
    assert_eq!(at("z", 21), two("A", "B"), "the `else` runs when the body ends, the handler leaves the entry");
    assert_eq!(at("s", 27), Some(InferredType::ClassName(ObjectOf::exactly("C"))), "a `finally` runs on every path");
}

/// A `del` unbinds a name: a read past it raises, so a path through it
/// reaches no join, and a read straight after it has no value.
#[test]
fn a_del_unbinds_the_name() {
    let src = "\
class A:
    pass
class B:
    pass
def f(c):
    x = A()
    if c:
        del x
    y = x
    z = A()
    del z
    w = z
    v = A()
    if c:
        del v
        v = B()
    u = v
";
    let fa = py_in(src, None);
    let at = |n: &str, row| fa.inferred_type_via_bag(n, Point::new(row, 8));
    assert_eq!(at("x", 8), Some(InferredType::ClassName(ObjectOf::exactly("A"))), "the path through `del` raises at the read");
    assert_eq!(at("z", 11), Some(InferredType::Never), "a read with nothing bound raises");
    let both = crate::model::file_analysis::join_all(
        &[InferredType::ClassName(ObjectOf::exactly("A")), InferredType::ClassName(ObjectOf::exactly("B"))],
        &crate::model::file_analysis::Unordered,
    );
    assert_eq!(at("v", 16), both, "a write after `del` binds it again");
}

/// `except E as e` binds an instance of `E` in its handler and unbinds the
/// name when the handler ends, so past the `try` only the paths that never
/// ran the handler hold what it held before.
#[test]
fn an_except_name_is_bound_only_in_its_handler() {
    let src = "\
class A:
    pass
class E(Exception):
    pass
def f():
    e = A()
    try:
        g()
    except E as e:
        h = e
    y = e
";
    let fa = py_in(src, None);
    assert_eq!(fa.inferred_type_via_bag("e", Point::new(9, 12)), Some(InferredType::ClassName("E".into())));
    assert_eq!(fa.inferred_type_via_bag("e", Point::new(10, 8)), Some(InferredType::ClassName(ObjectOf::exactly("A"))));
}

/// `None` holds no value: joined with a typed path it makes the name
/// optional.
#[test]
fn a_none_literal_is_no_value() {
    let src = "\
class A:
    pass
def f(c):
    x = None
    if c:
        x = A()
    y = x
";
    let fa = py_in(src, None);
    assert_eq!(
        fa.inferred_type_via_bag("x", Point::new(6, 8)),
        Some(InferredType::Optional(Box::new(InferredType::ClassName(ObjectOf::exactly("A")))))
    );
}

#[test]
fn a_field_of_an_unread_declared_type_written_none_is_not_none() {
    let src = "\
import _t
class S:
    auth: _t.AuthType
    def __init__(self):
        self.auth = None
    def g(self):
        a = self.auth
        return a
";
    let fa = py_in(src, None);
    assert_ne!(fa.inferred_type_via_bag("a", Point::new(7, 15)), Some(InferredType::Undef));
}

#[test]
fn a_field_written_none_and_a_class_holds_that_class_or_none() {
    let src = "\
class CID:
    pass
class P:
    headers: CID[str]
    def __init__(self):
        self.headers = None
    def prep(self):
        self.headers = CID()
def f(p: P):
    headers = p.headers
    return headers
";
    let fa = py_in(src, None);
    // `CID[str]` declares the slot, and a join with `None` in it doesn't
    // fit the declaration, so the slot reads it (`declared-bounds.md`
    // §Slots); without one the slot is what the writes leave, or anything
    // another file writes.
    assert_eq!(
        fa.inferred_type_via_bag("headers", Point::new(10, 11)),
        Some(InferredType::Parametric(crate::model::file_analysis::ParametricType::Instance {
            base: "CID".into(),
            args: vec![InferredType::String],
        }))
    );
    let undeclared = py_in(&src.replace("    headers: CID[str]\n", ""), None);
    assert_eq!(
        undeclared.inferred_type_via_bag("headers", Point::new(9, 11)),
        Some(InferredType::Open(Box::new(InferredType::ClassName(ObjectOf::exactly("CID"))), Beside::Anything))
    );
}

/// An annotation is advisory: nothing at run time holds a value to it, so a
/// known written value reads as itself, fitting or not, and the annotation
/// answers only where no value is known.
#[test]
fn an_annotation_bounds_every_later_write() {
    let src = "\
class Base: pass
class Sub(Base): pass
def f(): pass
y: Base = Base()
y = Sub()
y
y = f()
y
z: int = 1
z = 'x'
z
def p(a: int):
    a = f()
    return a
";
    let fa = py_in(src, None);
    let class = |c: &str| Some(InferredType::ClassName(c.into()));
    assert_eq!(fa.inferred_type_via_bag("y", Point::new(5, 0)), Some(InferredType::ClassName(ObjectOf::exactly("Sub"))), "a fitting write narrows");
    assert_eq!(fa.inferred_type_via_bag("y", Point::new(7, 0)), class("Base"), "an untyped write reads the bound");
    assert_eq!(fa.inferred_type_via_bag("z", Point::new(10, 0)), Some(InferredType::String), "a write past the bound stands");
    assert_eq!(fa.inferred_type_via_bag("a", Point::new(13, 11)), Some(InferredType::Numeric), "a parameter's too");
}

/// A parameter rebound to a value of another type reads that value: the
/// annotation says what the caller passes, not what the body keeps.
#[test]
fn a_rebound_annotated_parameter_reads_its_new_value() {
    let src = "\
class Path:
    def exists(self): pass
def f(path: str):
    path = Path(path)
    path.exists()
";
    let fa = py_in(src, None);
    assert_eq!(fa.inferred_type_via_bag("path", Point::new(4, 4)), Some(InferredType::ClassName(ObjectOf::exactly("Path"))));
}

/// A member write through an annotated local is filed under the class the
/// local settles to, never under the annotation a round read before the
/// local's value was found.
#[test]
fn a_member_write_lands_on_the_settled_receiver_only() {
    let src = "\
class Base: pass
class Sub(Base): pass
class H:
    def __init__(self):
        self.s = Sub()
    def f(self):
        p: Base = self.s
        p.k = 1
";
    let fa = py_in(src, None);
    let on = |class: &str| {
        let member = fa.witnesses.all().iter().any(|w| {
            matches!(&w.attachment, crate::model::witnesses::WitnessAttachment::Member { owner, name, .. } if owner == class && name == "k")
        });
        let slot = fa.symbols().iter().any(|s| s.name == "k" && s.package.as_deref() == Some(class));
        member || slot
    };
    assert_eq!(fa.inferred_type_via_bag("p", Point::new(7, 8)), Some(InferredType::Open(Box::new(InferredType::ClassName(ObjectOf::exactly("Sub"))), Beside::Anything)));
    assert!(on("Sub"), "the write lands on the settled receiver's class");
    assert!(!on("Base"), "and on no class an unsettled round read");
}

/// A write in a nested block reads by the same rule as the same write
/// written flat: the shape of the code never decides how a bound reads.
#[test]
fn a_nested_write_reads_as_its_flat_twin() {
    let flat = py_in("x: int = 0\nx = 's'\nx\n", None);
    let nested = py_in("x: int = 0\nif c:\n    x = 's'\n    x\n", None);
    assert_eq!(flat.inferred_type_via_bag("x", Point::new(2, 0)), Some(InferredType::String));
    assert_eq!(nested.inferred_type_via_bag("x", Point::new(3, 4)), Some(InferredType::String));
}

/// A body stops only where something in it may raise, so a handler starts
/// from the writes a later statement or call follows; only the paths that
/// complete go on past a `finally`.
#[test]
fn a_try_unwinds_only_where_it_may_raise() {
    let src = "\
class A:
    pass
class B:
    pass
class C:
    pass
def f(c):
    x = A()
    try:
        x = B()
    except E:
        u = x
    y = A()
    try:
        y = B()
        g()
    finally:
        if c:
            y = C()
    w = y
";
    let fa = py_in(src, None);
    let two = |a: &str, b: &str| {
        crate::model::file_analysis::join_all(
            &[a, b].map(|c| InferredType::ClassName(ObjectOf::exactly(c))),
            &crate::model::file_analysis::Unordered,
        )
    };
    assert_eq!(fa.inferred_type_via_bag("x", Point::new(11, 12)), Some(InferredType::ClassName(ObjectOf::exactly("A"))), "nothing raises past the write");
    assert_eq!(fa.inferred_type_via_bag("y", Point::new(19, 8)), two("B", "C"), "the entry value only unwinds through the finally");
}

/// A keyword argument (`f(b=2)`) is the key the callee's parameter `b`
/// declares, never a read of a variable `b`; the receiver is no key.
#[cfg(feature = "python")]
#[test]
fn a_keyword_argument_is_its_parameter() {
    let src = "def f(a, b=1, *args, d, **kw):
    return b
f(1, b=2, d=4)
class C:
    def m(self, x: int):
        return x
C().m(x=1)
";
    let fa = py_in(src, None);
    let lines: Vec<&str> = src.lines().collect();
    let at = |row: usize, needle: &str| Point::new(row, lines[row].find(needle).unwrap());
    let def = fa.find_definition(at(2, "b="), None).expect("label goes to its parameter");
    assert_eq!((def.start.row, def.start.column), (0, 9));
    let def = fa.find_definition(at(6, "x="), None).expect("method label");
    assert_eq!((def.start.row, def.start.column), (4, lines[4].find("x:").unwrap()));
    assert!(!fa.symbols().iter().any(|s| s.kind == SymKind::HashKeyDef && s.name == "self"), "the receiver is no key");

    let mut edits: Vec<(usize, usize)> =
        fa.rename_at(Point::new(0, 9), "c").expect("renames").into_iter().map(|(s, _)| (s.start.row, s.start.column)).collect();
    edits.sort();
    assert_eq!(edits, [(0, 9), (1, 11), (2, 5)]);
}

/// A `def` states each parameter and how a call reaches it: `/` places the
/// ones before it, a bare `*` or `*args` names the ones after it, `*args`
/// and `**kw` collect what is left, and `self` is the receiver.
#[cfg(feature = "python")]
#[test]
fn a_def_states_how_each_parameter_is_reached() {
    use crate::model::file_analysis::{ParamPass, SymbolDetail};
    let fa = py_in("class C:\n    def m(self, a, b=1, /, c=2, *args, d, e=3, **kw):\n        return a\n", None);
    let m = fa.symbols().iter().find(|s| s.name == "m").unwrap();
    let SymbolDetail::Sub { params, .. } = &m.detail else { panic!("{:?}", m.detail) };
    let got: Vec<(&str, ParamPass, Option<&str>, Option<&str>, bool)> = params
        .iter()
        .map(|p| (p.name.as_str(), p.pass, p.key.as_deref(), p.default.as_deref(), p.is_invocant()))
        .collect();
    use ParamPass::*;
    assert_eq!(
        got,
        [
            ("self", Positional, None, None, true),
            ("a", Positional, None, None, false),
            ("b", Positional, None, Some("1"), false),
            ("c", Either, Some("c"), Some("2"), false),
            ("*args", RestPositional, None, None, false),
            ("d", Named, Some("d"), None, false),
            ("e", Named, Some("e"), Some("3"), false),
            ("**kw", RestNamed, None, None, false),
        ]
    );
}

/// A bare word written as a call's argument may be a label: completion
/// offers the callee's parameters as `name=` (the ones not yet passed and
/// reachable by name), in its own file and through an import.
#[cfg(feature = "python")]
#[test]
fn a_call_argument_completes_the_callees_labels() {
    let db = "def connect(host, /, timeout=30, *, retry=False, **opts):\n    pass\n";
    let app = "from pkg.db import connect\n\ndef local(name, size=1):\n    pass\n\nlocal(|)\nconnect(timeout=1, |)\n";
    let at = app.find('|').unwrap();
    let app_src = format!("{}{}", &app[..at], &app[at + 1..]);
    let second = app_src.rfind(", ").unwrap() + 2;
    let (t, idx) = indexed("pylabels", &[("pkg/__init__.py", ""), ("pkg/db.py", db), ("pkg/app.py", &app_src)]);
    let path = t.0.join("pkg/app.py");
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_python::LANGUAGE.into()).unwrap();
    let tree = parser.parse(&app_src, None).unwrap();
    let store = crate::index::open_docs::OpenDocs::new();
    let canon = crate::util::canonical_path::CanonicalPath::resolve(path.clone());
    let point_of = |byte: usize| {
        let row = app_src[..byte].matches('\n').count();
        Point::new(row, byte - app_src[..byte].rfind('\n').map_or(0, |n| n + 1))
    };
    let labels = |byte: usize| -> Vec<(String, Option<String>)> {
        let (items, _) =
            crate::lsp::backend::pack_completion(&store, &fa, &app_src, &tree, point_of(byte), "python", Some(&canon), &idx, None, crate::lsp::symbols::MethodTypes::InList);
        items.into_iter().filter(|i| i.label.ends_with('=')).map(|i| (i.label, i.insert_text)).collect()
    };
    assert_eq!(
        labels(at),
        vec![("name=".to_string(), Some("name=".to_string())), ("size=".to_string(), Some("size=".to_string()))],
    );
    // `host` is positional-only and `timeout` is passed; `**opts` names no
    // key of its own.
    assert_eq!(labels(second).into_iter().map(|(l, _)| l).collect::<Vec<_>>(), ["retry="]);
}

/// Calling a class constructs it: its labels are its `__init__`'s
/// parameters after `self`.
#[cfg(feature = "python")]
#[test]
fn calling_a_class_completes_its_init_labels() {
    let src = "class Point:\n    def __init__(self, x, y=0):\n        pass\n\nPoint()\n";
    let (t, idx) = indexed("pyctorlabels", &[("pkg/__init__.py", ""), ("pkg/m.py", src)]);
    let path = t.0.join("pkg/m.py");
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_python::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let store = crate::index::open_docs::OpenDocs::new();
    let canon = crate::util::canonical_path::CanonicalPath::resolve(path.clone());
    let (items, _) = crate::lsp::backend::pack_completion(&store, &fa, src, &tree, Point::new(4, 6), "python", Some(&canon), &idx, None, crate::lsp::symbols::MethodTypes::InList);
    let labels: Vec<String> = items.into_iter().map(|i| i.label).filter(|l| l.ends_with('=')).collect();
    assert_eq!(labels, ["x=", "y="]);
}

/// A call's key lands on the parameter of the callable the call runs,
/// wherever it is declared: an imported function's, an imported class's
/// `__init__` (inherited too), a method of an imported class's instance.
#[cfg(feature = "python")]
#[test]
fn a_call_key_lands_on_the_callees_parameter_across_files() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let lib = "def connect(host, timeout=30):\n    pass\n\nclass Base:\n    def __init__(self, size=1):\n        pass\n\nclass A(Base):\n    def m(self, retries=3):\n        pass\n";
    let app = "from pkg.lib import connect, A\n\nconnect('h', timeout=1)\nA(size=2)\nA().m(retries=4)\n";
    let (t, idx) = indexed("pycallee", &[("pkg/__init__.py", ""), ("pkg/lib.py", lib), ("pkg/app.py", app)]);
    let path = t.0.join("pkg/app.py");
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let store = OpenDocs::new();
    let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path.clone()));
    for (at, want) in [(Point::new(2, 13), (0, 18)), (Point::new(3, 2), (4, 23)), (Point::new(4, 6), (8, 16))] {
        let cs = resolve(&store, &fa, key.clone(), at, Some(&idx), OverrideScope::default());
        let defs: Vec<(String, usize, usize)> = cs
            .definitions()
            .iter()
            .map(|d| (d.key.canonical_path().unwrap().file_name().unwrap().to_string_lossy().to_string(), d.span.start.row, d.span.start.column))
            .collect();
        assert_eq!(defs, [("lib.py".to_string(), want.0, want.1)], "goto-def from {at:?}");
    }
}

/// A module function's named input is that module's: two modules
/// declaring the same function keep their parameters apart.
#[cfg(feature = "python")]
#[test]
fn a_module_functions_keys_are_its_modules() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let f = "def f(timeout=1):\n    pass\n";
    let app = "from pkg.m1 import f\n\nf(timeout=2)\n";
    let (t, idx) = indexed("pymodinput", &[("pkg/__init__.py", ""), ("pkg/m1.py", f), ("pkg/m2.py", f), ("pkg/app.py", app)]);
    let store = OpenDocs::new();
    let refs_from = |rel: &str| -> Vec<String> {
        let path = t.0.join(rel);
        let fa = idx.workspace_file_for_test(&path).unwrap();
        let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path));
        let cs = resolve(&store, &fa, key, Point::new(0, 6), Some(&idx), OverrideScope::default());
        let mut files: Vec<String> = cs
            .references()
            .iter()
            .map(|l| l.key.canonical_path().unwrap().file_name().unwrap().to_string_lossy().to_string())
            .collect();
        files.sort();
        files
    };
    assert_eq!(refs_from("pkg/m1.py"), ["app.py", "m1.py"]);
    assert_eq!(refs_from("pkg/m2.py"), ["m2.py"]);
}

/// A lambda is a callable written as a value: a call by the name holding
/// it passes keys of the lambda's own parameters, which no other callable
/// of the same parameter name shares.
#[cfg(feature = "python")]
#[test]
fn a_lambda_called_by_its_name_takes_its_keys() {
    let src = "def f(timeout):\n    return timeout\nf(timeout=1)\ng = lambda timeout: timeout\ng(timeout=2)\n";
    let fa = py_in(src, None);
    let def = fa.find_definition(Point::new(4, 2), None).expect("label goes to the lambda's parameter");
    assert_eq!((def.start.row, def.start.column), (3, 11));
    let def = fa.find_definition(Point::new(2, 2), None).expect("the def's label stays the def's");
    assert_eq!((def.start.row, def.start.column), (0, 6));
    let mut edits: Vec<(usize, usize)> =
        fa.rename_at(Point::new(3, 11), "t").expect("renames").into_iter().map(|(s, _)| (s.start.row, s.start.column)).collect();
    edits.sort();
    assert_eq!(edits, [(3, 11), (3, 20), (4, 2)]);
}

/// A class the standard library builds from its annotated fields has the
/// constructor it writes, and each field is a key that constructor takes:
/// `A(timeout=1)` goes to the field, and renaming the field renames it.
#[test]
fn a_generated_constructor_takes_its_fields() {
    let src = "from dataclasses import dataclass
from typing import NamedTuple, TypedDict, ClassVar
@dataclass(frozen=True)
class A:
    timeout: int
    retries: int = 3
    limit: ClassVar[int] = 1
class B(NamedTuple):
    timeout: int
class C(TypedDict):
    timeout: int
A(timeout=1)
B(timeout=1)
C(timeout=1)
";
    let fa = py_in(src, Some(&module(&["m"], false)));
    let lines: Vec<&str> = src.lines().collect();
    for (call, field) in [(11, 4), (12, 8), (13, 10)] {
        let def = fa
            .find_definition(Point::new(call, lines[call].find("timeout").unwrap()), None)
            .unwrap_or_else(|| panic!("label on line {call} goes to its field"));
        assert_eq!((def.start.row, def.start.column), (field, 4), "line {call}");
    }
    let mut edits: Vec<usize> =
        fa.rename_at(Point::new(4, 4), "t").expect("renames").into_iter().map(|(s, _)| s.start.row).collect();
    edits.sort();
    edits.dedup();
    assert_eq!(edits, [4, 11]);
    assert!(
        !fa.symbols().iter().any(|s| s.name == "limit" && matches!(s.kind, SymKind::HashKeyDef)),
        "a ClassVar is no field"
    );
}

/// A name the pattern gives a def is the language's: nothing at the class's
/// name spells `__init__`, so a rename of it refuses instead of writing the
/// new name over the class's.
#[test]
fn a_generated_constructor_is_not_renamed() {
    use crate::index::resolve::{resolve, OverrideScope};
    let src = "from dataclasses import dataclass\n@dataclass\nclass A:\n    timeout: int\nclass B(A):\n    def go(self):\n        A.__init__(self, 1)\n";
    let fa = py_in(src, Some(&module(&["m"], false)));
    let docs = crate::index::open_docs::OpenDocs::new();
    let key = crate::index::open_docs::FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from("/w/m.py")));
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test("/w/m.py".into(), py_in(src, Some(&module(&["m"], false))));
    let set = resolve(&docs, &fa, key, Point::new(6, 12), Some(&idx), OverrideScope::default());
    assert_eq!(set.rename_edits("setup").unwrap_err(), "`__init__` is a name the language gives, so it can't be renamed");
}

/// A call the user has not closed completes the labels it would have
/// closed: the cursor reparse closes the innermost open bracket, and the
/// callee is read on the finished buffer where the written one left none.
#[cfg(feature = "python")]
#[test]
fn an_unclosed_call_completes_its_labels() {
    let decl = "def local(name, size=1):\n    pass\n\ndef pick(n, m=2):\n    pass\n\nclass K:\n    def go(self, speed=1):\n        pass\n\nk = K()\n";
    let labels = |body: &str| -> Vec<String> {
        let marked = format!("{decl}{body}");
        let at = marked.find('|').unwrap();
        let src = marked.replacen('|', "", 1);
        let row = src[..at].matches('\n').count();
        let point = Point::new(row, at - src[..at].rfind('\n').map_or(0, |n| n + 1));
        let path = std::path::PathBuf::from("complete.py");
        let driver = crate::build::language_driver::LanguageRegistry::compiled();
        let idx = crate::index::module_index::ModuleIndex::new_for_test();
        idx.insert_workspace_for_test(path.clone(), driver.for_path(&path).unwrap().analyze(&src));
        let fa = idx.workspace_file_for_test(&path).unwrap();
        let tree = driver.for_path(&path).unwrap().make_parser().parse(&src, None).unwrap();
        let store = crate::index::open_docs::OpenDocs::new();
        let canon = crate::util::canonical_path::CanonicalPath::fixture(path);
        let (items, _) = crate::lsp::backend::pack_completion(&store, &fa, &src, &tree, point, "python", Some(&canon), &idx, None, crate::lsp::symbols::MethodTypes::InList);
        let mut l: Vec<String> = items.into_iter().map(|i| i.label).filter(|l| l.ends_with('=')).collect();
        l.sort();
        l
    };
    let both = ["name=", "size="];
    for (body, want) in [
        ("local(|", &both[..]),
        ("local(name=1, |", &["size="][..]),
        ("local(name=1, |\nx = 2\n", &["size="]),
        ("def h():\n    x = local(name=1, |\n    return x\n", &["size="]),
        ("local(name=1, pick(|", &["m=", "n="]),
        ("local(name=1, pick(|\nx = 2\n", &["m=", "n="]),
        ("local([1, 2], |", &both),
        ("local([1, |", &[]),
        ("local(name=1, {'a': |", &[]),
        ("local(name=1, (|", &[]),
        ("k.go(|", &["speed="]),
        ("local(na|, size=2)\n", &["name="]),
        ("local(pick(|, size=2)\n", &["m=", "n="]),
    ] {
        assert_eq!(labels(body), want, "{body:?}");
    }
}

/// Python writes a list, a tuple and a dict in its own words; a keyed
/// shape has no spelling there and keeps the engine's. (Its scalar tags
/// keep the engine's words: only `None` is mapped.)
#[cfg(feature = "python")]
#[test]
fn containers_display_in_pythons_words() {
    use crate::model::file_analysis::{Held, KeyRest, ListForm, Seq, SharedKeys};
    let fa = py_in("", None);
    let held = |t: InferredType| Held::new(t);
    let list = InferredType::Sequence(Seq::new(vec![], vec![held(InferredType::String)], ListForm::Ref, false));
    assert_eq!(fa.render_type(&list), "list[String]");
    let tuple =
        InferredType::Sequence(Seq::new(vec![held(InferredType::String), held(InferredType::Bool)], vec![], ListForm::Ref, true));
    assert_eq!(fa.render_type(&tuple), "tuple[String, Bool]");
    let map = InferredType::HashWithKeys {
        keys: SharedKeys::new(vec![]),
        rest: Some(KeyRest { key: held(InferredType::String), value: held(InferredType::Bool) }),
        form: ListForm::Ref, made: false,
    };
    assert_eq!(fa.render_type(&map), "dict[String, Bool]");
    let shape = InferredType::HashWithKeys {
        keys: SharedKeys::new(vec![("id".to_string(), Some(held(InferredType::String)))]),
        rest: None,
        form: ListForm::Ref, made: true,
    };
    assert_eq!(fa.render_type(&shape), "{ id: String }");
}

/// A subscripted container annotation states its elements, and a starred
/// parameter's annotation is each value it collects.
#[cfg(feature = "python")]
#[test]
fn container_annotations_state_their_elements() {
    let src = "\
def f(a: list[int], b: dict[str, int], c: tuple[int, str], d: tuple[int, ...], *args: str, **kw: int):
    return a
";
    let fa = py_in(src, None);
    let body = Point::new(1, 4);
    let shown = |v: &str| fa.inferred_type_via_bag(v, body).map(|t| fa.render_type(&t)).unwrap_or_default();
    assert_eq!(shown("a"), "list[Numeric]");
    assert_eq!(shown("b"), "dict[String, Numeric]");
    assert_eq!(shown("c"), "tuple[Numeric, String]");
    assert_eq!(shown("d"), "list[Numeric]");
    assert_eq!(shown("args"), "list[String|…]");
    assert_eq!(shown("kw"), "dict[String|…, Numeric|…]");
}


/// An annotation is read as deep as it is written, on a stack too small for a
/// recursion that deep: the build makes its own room (`with_stack_for`).
#[cfg(feature = "python")]
#[test]
fn a_deeply_nested_annotation_is_read() {
    let src = format!("def f(a: {}int{}):\n    return a\n", "list[".repeat(500), "]".repeat(500));
    let is_a_list = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let fa = crate::build::language_driver::LanguageRegistry::compiled().for_id("python").expect("compiled in").analyze(&src);
            fa.inferred_type_via_bag("a", Point::new(1, 4)).is_some_and(|t| t.is_array_shaped())
        })
        .expect("spawn")
        .join()
        .expect("the build must not overflow the stack");
    assert!(is_a_list);
}

/// A loop variable holds an element of a list, a key of a dict.
#[cfg(feature = "python")]
#[test]
fn a_loop_binds_elements_and_a_dicts_keys() {
    let src = "\
def f(xs: list[int], d: dict[str, int]):
    for x in xs:
        x
    for k in d:
        k
    ys = [y for y in xs]
";
    let fa = py_in(src, None);
    let shown = |v: &str, row, col| fa.inferred_type_via_bag(v, Point::new(row, col)).map(|t| fa.render_type(&t)).unwrap_or_default();
    assert_eq!(shown("x", 2, 8), "Numeric");
    assert_eq!(shown("k", 4, 8), "String");
    assert_eq!(shown("y", 5, 10), "Numeric");
}

#[test]
fn a_loop_reads_the_iteration_protocol() {
    let src = "\
from typing import Iterator
class Item:
    pass
class Cursor:
    def __next__(self) -> Item:
        pass
class Bag:
    def __iter__(self) -> Cursor:
        pass
def f(xs: set[int], it: Iterator[str], b: Bag):
    for x in xs:
        x
    for s in it:
        s
    for i in b:
        i
";
    let fa = py_in(src, None);
    let shown = |v: &str, row, col| fa.inferred_type_via_bag(v, Point::new(row, col)).map(|t| fa.render_type(&t)).unwrap_or_default();
    assert_eq!(shown("x", 11, 8), "Numeric");
    assert_eq!(shown("s", 13, 8), "String");
    assert_eq!(shown("i", 15, 8), "Item");
}

#[test]
fn literals_have_shapes_and_subscripts_drill() {
    let src = "\
def f(b: list[int]):
    a = [1, 'x']
    t = (1, 'a')
    d = {'k': 1, 'j': 'x'}
    x = d['k']
    y = a[1]
    z = t[-1]
    s = [*b, 'q']
    u = s[-1]
    e = {**d, 'n': 2}
    n = e['n']
    w = a[i]
    pass
";
    let fa = py_in(src, None);
    let shown = |v: &str| fa.inferred_type_via_bag(v, Point::new(12, 4)).map(|t| fa.render_type(&t)).unwrap_or_default();
    assert_eq!(shown("x"), "Numeric");
    assert_eq!(shown("y"), "String");
    assert_eq!(shown("z"), "String");
    // `[*b, 'q']` is an open list: the 'q' joins its repeated slot.
    assert_eq!(shown("u"), "Hopefully<Numeric|String>");
    assert_eq!(shown("n"), "Numeric");
    assert_eq!(shown("w"), "Hopefully<Numeric|String>", "a computed index is any entry's");
    assert_eq!(shown("t"), "tuple[Numeric, String]");
}

#[test]
fn part_writes_are_deltas_joined_past_their_constructs() {
    let src = "\
def f(x, k, items):
    c = {'host': 'db'}
    c['port'] = 1
    if x:
        c['host'] = Item()
    q = []
    for i in items:
        q.append(Item())
    l = [1, 'a']
    l.pop()
    m = {'a': 1}
    m[k] = 'x'
    e = {'a': 1}
    g(e)
    t = [1, 'a']
    t[0] = Item()
    pass

class Item: pass
";
    let fa = py_in(src, None);
    let shown = |v: &str| fa.inferred_type_via_bag(v, Point::new(16, 4)).map(|t| fa.render_type(&t)).unwrap_or_default();
    let got: Vec<String> = ["c", "q", "l", "m", "e", "t"].iter().map(|v| shown(v)).collect();
    assert_eq!(got, ["{ host: String|Item, port: Numeric }", "list[Item]", "tuple[Numeric]", "{ a: Numeric|String, … }", "{ a?: Numeric|…, … }", "tuple[Item, String]"]);
}

#[test]
fn a_part_write_through_a_member_grows_the_member() {
    let src = "\
class A:
    def __init__(self):
        self.opts = {'a': 1}

    def set(self):
        self.opts['b'] = 'x'

    def get(self):
        o = self.opts
        return o
";
    let fa = py_in(src, None);
    let shown = fa.inferred_type_via_bag("o", Point::new(9, 8)).map(|t| fa.render_type(&t)).unwrap_or_default();
    // `set` may not have run: `b` is hoped for, and a read out of a member
    // is open to writes this file does not see.
    assert_eq!(shown, "{ a?: Numeric|…, b?: String|…, … }|…");
}

#[test]
fn a_comprehension_is_a_list_or_map_of_its_body() {
    let src = "\
class Item:
    pass

def f():
    xs = [Item(), Item()]
    ys = [x for x in xs]
    d = {x: 1 for x in ['a']}
    return ys, d
";
    let fa = py_in(src, None);
    let shown = |v: &str| fa.inferred_type_via_bag(v, Point::new(7, 4)).map(|t| fa.render_type(&t)).unwrap_or_default();
    assert_eq!(shown("ys"), "list[Item]");
    assert_eq!(shown("d"), "dict[String, Numeric]");
}

#[test]
fn list_edit_calls_are_deltas() {
    let src = "\
def f():
    e = [1]
    e.extend(['a'])
    i = [1]
    i.insert(0, 'a')
    c = [1, 'a']
    c.clear()
    d = {'a': 1}
    d.update({'b': 'x'})
    d.setdefault('a', 'y')
    d.setdefault('c', 2.5)
    return 0
";
    let fa = py_in(src, None);
    let shown = |v: &str| fa.inferred_type_via_bag(v, Point::new(11, 4)).map(|t| fa.render_type(&t)).unwrap_or_default();
    let got: Vec<String> = ["e", "i", "c", "d"].iter().map(|v| shown(v)).collect();
    assert_eq!(got, ["tuple[Numeric, String]", "list[Numeric|String]", "tuple[]", "{ a: Numeric, b: String, c: Numeric }"]);
}

/// `insert` puts in the list it is given as one value (python: `[['a'], [1]]`).
#[test]
fn an_inserted_list_is_one_value() {
    let src = "\
def f():
    a = [['a']]
    a.insert(1, [1])
    b = a[1]
    return 0
";
    let fa = py_in(src, None);
    assert_eq!(fa.inferred_type_via_bag("b", Point::new(4, 4)).map(|t| fa.render_type(&t)).unwrap_or_default(), "Hopefully<tuple[Numeric]>");
}

/// What stands before the position stays; a computed one may be the front.
#[test]
fn a_list_edit_past_the_front_keeps_what_stands_before_it() {
    let src = "\
def f(n):
    a = ['a', 1]
    a.insert(1, 2)
    b = ['a', 1]
    b.pop(1)
    c = ['a', 1]
    del c[1]
    d = ['a', 1]
    d.insert(n, 2)
    return 0
";
    let fa = py_in(src, None);
    let shown = |v: &str| fa.inferred_type_via_bag(v, Point::new(9, 4)).map(|t| fa.render_type(&t)).unwrap_or_default();
    let got: Vec<String> = ["a", "b", "c", "d"].iter().map(|v| shown(v)).collect();
    assert_eq!(got, ["Sequence<String, Numeric…>", "Sequence<String, Numeric…>", "Sequence<String, Numeric|None…>", "list[Numeric|String]"]);
}

/// `del` and `pop` of a literal key take the element out, as python does
/// (python 3, run offline: `{'k': 1}`, `{'k': 1, 'n': {}}`, `{'k': 1}`,
/// `[2, 3]`); a level above the removed one is not made. A slot taken out
/// of a list may leave undef where it was, as perl's `delete` and php's
/// `unset` do: one rule for every language, so python's shift reads
/// `None` too.
#[test]
fn del_and_pop_take_the_element_out() {
    let src = "\
def f():
    a = {'k': 1, 'n': 2}
    del a['n']
    b = {'k': 1, 'n': {'m': 2}}
    del b['n']['m']
    c = {'k': 1, 'n': 2}
    c.pop('n')
    x = [1, 2, 3]
    del x[0]
    return 0
";
    let fa = py_in(src, None);
    let shown = |v: &str| fa.inferred_type_via_bag(v, Point::new(9, 4)).map(|t| fa.render_type(&t)).unwrap_or_default();
    let got: Vec<String> = ["a", "b", "c", "x"].iter().map(|v| shown(v)).collect();
    assert_eq!(got, ["{ k: Numeric }", "{ k: Numeric, n: HashRef }", "{ k: Numeric }", "list[Numeric|None]"]);
}

/// A tuple target unpacks each element: each name holds its slot of it.
#[test]
fn a_loop_unpacks_tuple_targets() {
    let src = "\
class Item:
    pass

def f(d: dict[str, int]):
    pairs = [('a', Item()), ('b', Item())]
    for k, v in pairs:
        v
    for (a, b) in pairs:
        a
    ys = [w for z, w in pairs]
    return ys
";
    let fa = py_in(src, None);
    let shown = |v: &str, row, col| fa.inferred_type_via_bag(v, Point::new(row, col)).map(|t| fa.render_type(&t)).unwrap_or_default();
    assert_eq!(shown("k", 6, 8), "String");
    assert_eq!(shown("v", 6, 8), "Item");
    assert_eq!(shown("a", 8, 8), "String");
    assert_eq!(shown("w", 9, 11), "Item");
    assert_eq!(shown("ys", 10, 4), "list[Item]");
}

#[test]
fn an_open_tuple_read_out_of_a_member_ends_as_an_open_shape_does() {
    let src = "\
class A:
    def __init__(self):
        self.pair = ('a', 1)
        self.opts = {'a': 1}

    def get(self):
        p = self.pair
        o = self.opts
        return o
";
    let fa = py_in(src, None);
    let shown = |v: &str| fa.inferred_type_via_bag(v, Point::new(8, 8)).map(|t| fa.render_type(&t)).unwrap_or_default();
    assert_eq!((shown("p"), shown("o")), ("tuple[String|…, Numeric|…, …]|…".to_string(), "{ a?: Numeric|…, … }|…".to_string()));
}

/// A name's spelling states its role: a leading underscore marks a method
/// or class attribute internal, double underscores on both sides name what
/// the runtime calls. Neither is a hook and internal both.
#[test]
fn a_names_spelling_marks_it_internal_or_a_hook() {
    use crate::model::file_analysis::SymbolFlags as F;
    let m = module(&["app"], false);
    let fa = py_in(
        "class A:\n    _cache = {}\n    limit = 1\n    def __eq__(self, o):\n        pass\n    def _load(self):\n        pass\n    def __mangled(self):\n        pass\n    def run(self):\n        pass\n",
        Some(&m),
    );
    let role = |name: &str| {
        fa.symbols()
            .iter()
            .find(|s| s.name.ends_with(name) && !matches!(s.kind, crate::model::file_analysis::SymKind::Variable))
            .unwrap()
            .flags
            & (F::INTERNAL | F::HOOK)
    };
    assert_eq!(role("_cache"), F::INTERNAL);
    assert_eq!(role("limit"), F::empty());
    assert_eq!(role("__eq__"), F::HOOK);
    assert_eq!(role("_load"), F::INTERNAL);
    assert_eq!(role("__mangled"), F::INTERNAL);
    assert_eq!(role("run"), F::empty());
}

/// A module's global is a place other modules set (`mod.G = …`): a
/// function reads it as it was or anything past its entry and past each
/// call, until it writes it itself. Module code runs once, from the top,
/// and keeps what it writes.
#[test]
fn a_module_global_opens_past_entry_and_each_call() {
    let ret = |src: &str| py_in(src, None).sub_return_type_at_arity("f", Some(0));
    let bar = || InferredType::ClassName(ObjectOf::exactly("Bar"));
    assert_eq!(ret("G = None\ndef f():\n    return G\n"), Some(InferredType::Unknown), "open past the entry swallows undef");
    let written = "class Bar: pass\nG = None\ndef f():\n    global G\n    G = Bar()\n    return G\n";
    assert_eq!(ret(written), Some(bar()), "a write the body follows replaces what came before");
    let called = "class Bar: pass\nG = None\ndef f():\n    global G\n    G = Bar()\n    hi()\n    return G\n";
    assert_eq!(ret(called), Some(InferredType::Open(Box::new(bar()), Beside::Anything)), "a call may set it");
    let stored = "class Bar: pass\nG = None\ndef f():\n    global G\n    G = Bar(hi())\n    return G\n";
    assert_eq!(ret(stored), Some(bar()), "a call in the stored right side runs before the store");
    let looped = "class Bar: pass\nG = None\ndef f():\n    global G\n    G = Bar()\n    while c:\n        r = G\n        hi()\n    return r\n";
    assert_eq!(ret(looped), Some(InferredType::Open(Box::new(bar()), Beside::Anything)), "a pass reads what the last pass's call left");
    let fa = py_in("G = None\nhi()\nk = G\n", None);
    assert_eq!(fa.inferred_type_via_bag("k", Point { row: 3, column: 0 }), Some(InferredType::Undef), "module code keeps what it writes");
}


/// Every write python's list and dict methods and subscripts make is the
/// solver's: a subscript no syntax says the container of keeps what the
/// container is, a default lands only where the key may be missing, and an
/// extend by something whose values nothing names adds any number of them.
#[test]
fn list_and_dict_edits_say_what_they_leave() {
    let shown = |body: &str| {
        let fa = py_in(&format!("def f(k, c, ys):\n{body}    return v\n"), None);
        fa.sub_return_type_at_arity("f", None).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    let lines = |ls: &[&str]| ls.iter().map(|l| format!("    {l}\n")).collect::<String>();
    // The caller holds what is returned, so each part reads open beside it.
    let all = [
        (lines(&["v = {'a': 1}", "v.setdefault('a', 'x')"]), "{ a?: Numeric|…, … }"),
        (lines(&["v = {'a': 1}", "v.setdefault('b', 'x')"]), "{ a?: Numeric|…, b?: String|…, … }"),
        (lines(&["v = {}", "if c: v['a'] = 1", "v.setdefault('a', 'x')"]), "{ a?: Numeric|String|…, … }"),
        (lines(&["v = [1]", "v.extend(['x'])"]), "tuple[Numeric|…, String|…, …]"),
        (lines(&["v = [1]", "v.extend(ys)"]), "tuple[Numeric|…, …]"),
        (lines(&["v = [1]", "for y in ys: v.extend(['x'])"]), "Sequence<Numeric|…, (String|…)…>"),
        (lines(&["v = ['b', 1]", "v.sort()"]), "tuple[Numeric|String|…, Numeric|String|…, …]"),
        (lines(&["v = {'a': 1}", "v[k] = 'x'"]), "{ a?: Numeric|String|…, … }"),
        (lines(&["v = [1, 2]", "v[k] = 'x'"]), "Sequence<Numeric|String|…, Numeric|String|…, (String|…)…>"),
        (lines(&["v = {'p': {}}", "v['p'][k] = 'x'"]), "{ p?: dict[String, String]|…, … }"),
    ];
    for (body, want) in &all {
        assert_eq!(shown(body), *want, "{body}");
    }
}

/// A parameter holds what the call that entered its function passes it: by
/// place, by name, unpacked, or gathered by `*xs` and `**ks`. Its default
/// stands where the call passes it nothing, and the receiver is no argument.
#[test]
fn a_parameter_holds_what_the_call_passes() {
    let src = "\
class A:
    pass
class B:
    pass
class T:
    def id(self, x):
        return x
def same(x):
    return x
def second(a, b=A()):
    return b
def first(*xs):
    return xs[0]
def keyed(**ks):
    return ks['q']
def only(*, k):
    return k
def hand(*a, **k):
    return second(*a, **k)
def again(x, n):
    if n:
        return again(x, n - 1)
    return x
t = T()
place = same(A())
method = t.id(A())
default = second(1)
passed = second(1, B())
named = second(b=B(), a=1)
rest = first(A(), 1)
from_keys = keyed(q=B())
by_name_only = only(k=B())
handed = hand(1, B())
handed_named = hand(1, b=B())
starred = second(*(1, B()))
name_within = second(same(x=A()), B())
recursive = again(B(), 3)
end = 0
";
    let fa = py_in(src, None);
    let end = Point::new(src.lines().count() - 1, 0);
    for (var, holds) in [
        ("place", "A"),
        ("method", "A"),
        ("name_within", "B"),
        ("default", "A"),
        ("passed", "B"),
        ("named", "B"),
        ("rest", "A"),
        ("from_keys", "B"),
        ("by_name_only", "B"),
        ("handed", "B"),
        ("handed_named", "B"),
        ("starred", "B"),
        ("recursive", "B"),
    ] {
        assert_eq!(fa.inferred_type_via_bag(var, end), Some(InferredType::ClassName(ObjectOf::exactly(holds))), "{var}");
    }
}

/// `@staticmethod` says there is no receiver wherever it stands among the
/// decorators.
#[cfg(feature = "python")]
#[test]
fn a_staticmethod_among_other_decorators_has_no_receiver() {
    let fa = py_in("class A:\n    @one\n    @staticmethod\n    @two\n    def s(self):\n        return self\n    @one\n    @two\n    def m(this):\n        return this\n", None);
    let receiver = |name: &str| {
        let sym = fa.symbols().iter().find(|s| s.name == name).unwrap();
        sym.flags.contains(crate::model::file_analysis::SymbolFlags::RECEIVER)
    };
    assert!(!receiver("self"));
    assert!(receiver("this"));
}

#[cfg(feature = "python")]
#[test]
fn a_comprehension_runs_its_element_for_each_item() {
    let fa = crate::build::language_driver::LanguageRegistry::compiled()
        .for_path(std::path::Path::new("t.py"))
        .unwrap()
        .analyze("class B:\n    pass\ndef f(xs):\n    h = []\n    r = [h.append(B()) for i in xs]\n    return h\n");
    let h = fa.inferred_type_via_bag("h", tree_sitter::Point::new(5, 11)).map(|t| fa.render_type(&t));
    assert_eq!(h.as_deref(), Some("list[B|…]"));
}

/// `Lib()` is an object of exactly `Lib`, so a call on it asks `Lib` alone,
/// its own calls on `self` included; what a test or an annotation lets in
/// may be a child, whose methods answer too (`docs/adr/exact-classes.md`).
#[test]
fn a_call_asks_the_children_only_where_the_object_may_be_one() {
    for (body, reads) in [
        ("r = Lib().mk()", "String"),
        ("o = Lib()\n    r = o.go()", "String"),
        ("o = Kid()\n    r = o.go()", "Numeric"),
        ("o = Kid()\n    if c:\n        o = Lib()\n    r = o.mk()", "Numeric|String"),
        ("r = y.mk()", "Numeric|String"),
        ("if not isinstance(c, Lib):\n        return 'x'\n    r = c.mk()", "Numeric|String"),
    ] {
        let src = format!(
            "class Lib:\n    def mk(self):\n        return 'x'\n    def go(self):\n        return self.mk()\n\
             class Kid(Lib):\n    def mk(self):\n        return 1\n\
             def f(y: Lib, c):\n    {body}\n    return r\n"
        );
        let fa = py_in(&src, None);
        let held = fa.sub_return_type_at_arity("f", None).map(|t| fa.render_type(&t));
        assert_eq!(held.as_deref(), Some(reads), "{body}");
    }
}

/// A conditional expression is one of its arms, and `a or b` is `a` where
/// that is true.
#[test]
fn a_python_choice_gives_one_of_its_arms() {
    for (value, shown) in [("B() if n else C()", "B|C"), ("(B() if n else None) or C()", "B|C")] {
        let fa = py_in(&format!("class B: pass\nclass C: pass\ndef t(n):\n    return {value}\n"), None);
        assert_eq!(fa.sub_return_type_at_arity("t", None).map(|t| fa.render_type(&t)).as_deref(), Some(shown), "{value}");
    }
}

/// A target tuple or list hands each name the slot its place names, however
/// deep; `*rest` holds a list of the values, and what stands after it is any
/// of them. A tuple is one with or without its parens.
#[cfg(feature = "python")]
#[test]
fn a_python_value_is_taken_apart_into_names() {
    for (body, shown) in [
        ("x, y = B(), C()\n    return y", "C"),
        ("[x, (y, z)] = B(), (B(), C())\n    return z", "C"),
        ("x, y = B(), C()\n    x, y = y, x\n    return x", "C"),
        ("x, *y = B(), B(), B()\n    return y[1]", "Hopefully<B>"),
        ("*x, y = [C(), C()]\n    return y", "C"),
        ("for i, (x, y) in [(1, (B(), C()))]:\n        return y", "C"),
        ("return [y for x, [y, z] in [(1, [B(), C()])]][0]", "Hopefully<B>"),
    ] {
        let fa = py_in(&format!("class B: pass\nclass C: pass\ndef t(n):\n    {body}\n"), None);
        assert_eq!(fa.sub_return_type_at_arity("t", None).map(|t| fa.render_type(&t)).as_deref(), Some(shown), "{body}");
    }
}

/// An attribute written in a tuple is the class's, as one written alone is.
#[cfg(feature = "python")]
#[test]
fn a_python_value_is_taken_apart_into_places() {
    let src = "class B: pass\nclass C: pass\nclass P:\n    def __init__(self):\n        self.x, self.y = B(), C()\n    def t(self):\n        return self.y\ndef u():\n    d = {}\n    d['k'], d['m'] = B(), C()\n    return d['m']\n";
    let fa = py_in(src, None);
    let returns = |name| fa.sub_return_type_at_arity(name, None).map(|t| fa.render_type(&t));
    assert_eq!(returns("t").as_deref(), Some("C|…"));
    assert_eq!(returns("u").as_deref(), Some("C"));
    assert!(fa.symbols().every().any(|s| s.name == "y" && s.package.as_deref() == Some("P")), "`self.y` is declared on P");
}

/// The arm an element's write ends with is part of the value written, so
/// the element holds nothing it held before.
#[cfg(feature = "python")]
#[test]
fn a_python_element_written_with_a_choice_is_replaced() {
    let fa = py_in("class B: pass\nclass C: pass\ndef t(n):\n    x = {'a': 1}\n    x['a'] = B() if n else C()\n    return x['a']\n", None);
    assert_eq!(fa.sub_return_type_at_arity("t", None).map(|t| fa.render_type(&t)).as_deref(), Some("B|C"));
}

#[test]
fn an_assert_proves_what_it_tests() {
    let src = "\
class Foo:
    def run(self):
        pass
class A:
    def go(self):
        self.pet.run()
        assert isinstance(self.pet, Foo), 'why'
        self.pet.run()
";
    assert_eq!(run_receivers(src), vec![(5, None), (7, Some("Foo".to_string()))]);
}

/// A call through a value runs the callable it holds: a lambda under a
/// name, in a table or written at the call, never a function that only
/// shares the name of the variable called.
#[cfg(feature = "python")]
#[test]
fn a_call_through_a_value_runs_what_it_holds() {
    let returned = |body: &str| {
        let src = format!("class Dog: pass\nclass Cat: pass\ndef pick(): return Dog()\ndef f():\n{body}");
        let fa = py_in(&src, None);
        fa.sub_return_type_at_arity("f", Some(0)).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    assert_eq!(returned("    g = lambda x: x\n    return g(Cat())\n"), "Cat");
    assert_eq!(returned("    h = {'a': lambda: Cat()}\n    return h['a']()\n"), "Cat");
    assert_eq!(returned("    return (lambda x, y: y)(Dog(), Cat())\n"), "Cat");
    assert_eq!(returned("    pick = lambda: Cat()\n    return pick()\n"), "Cat");
    assert_eq!(returned("    return pick()\n"), "Dog");
}

/// `-> list` says a list and nothing of what is in it: the body does. A
/// declaration that says all of it is read alone.
#[cfg(feature = "python")]
#[test]
fn a_body_fills_in_what_its_declared_return_leaves_out() {
    let returned = |f: &str| {
        let fa = py_in(&format!("class Dog: pass\nclass Puppy(Dog): pass\n{f}"), None);
        fa.sub_return_type_at_arity("f", Some(0)).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    assert_eq!(returned("def f() -> dict:\n    return {'a': Dog()}\n"), "{ a: Dog }");
    assert_eq!(returned("def f() -> list:\n    return [Dog()]\n"), "tuple[Dog]");
    assert_eq!(returned("def f() -> Dog:\n    return Puppy()\n"), "Dog");
}

#[test]
fn a_callable_annotation_says_what_its_call_gives() {
    let returned = |annotation: &str| {
        let fa = py_in(&format!("class Cat: pass\ndef f(g: {annotation}):\n    return g(1)\n"), None);
        fa.sub_return_type_at_arity("f", Some(1)).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    assert_eq!(returned("Callable[[int, str], Cat]"), "Cat");
    assert_eq!(returned("Callable[..., Cat]"), "Cat");
    assert_eq!(returned("typing.Callable[[], Cat | None]"), "Cat|None");
    assert_eq!(returned("Callable"), "");
}

/// A lambda passed to another file's function is run in the file it is in.
#[cfg(feature = "python")]
#[test]
fn a_lambda_passed_to_another_file_is_run() {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test("/w/lib.py".into(), py_in("class Lib:\n    def apply(self, f, v):\n        return f(v)\n", Some(&module(&["lib"], false))));
    let src = "from lib import Lib\nclass Cat: pass\ndef made():\n    return Lib().apply(lambda v: Cat(), 1)\ndef passed():\n    return Lib().apply(lambda v: v, Cat())\n";
    let fa = py_in(src, Some(&module(&["use"], false)));
    let scope = crate::index::resolve::origin_scope(&idx, &fa, None);
    let returned = |name: &str| fa.sub_return_type_at_arity_ctx(name, crate::model::witnesses::ArgCount::Exactly(0), Some(&scope)).map(|t| fa.render_type(&t));
    assert_eq!(["made", "passed"].map(returned), [Some("use.Cat".to_string()), Some("use.Cat".to_string())]);
}

/// Calling an object runs its class's `__call__`; calling a class makes one.
#[cfg(feature = "python")]
#[test]
fn calling_an_object_runs_its_call_method() {
    let returned = |body: &str| {
        let fa = py_in(&format!("class Cat: pass\nclass Same:\n    def __call__(self, x):\n        return x\ndef f():\n    {body}\n"), None);
        fa.sub_return_type_at_arity("f", Some(0)).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    assert_eq!(returned("return Same()(Cat())"), "Cat");
    assert_eq!(returned("s = Same(); return s(Cat())"), "Cat");
    assert_eq!(returned("return Same()"), "Same");
}

/// A tested member returned is what the test left of it.
#[cfg(feature = "python")]
#[test]
fn a_tested_member_returned_is_what_the_test_left() {
    let returned = |body: &str| {
        let fa = py_in(&format!("class Dog: pass\nclass C:\n    pet: Dog | None\n    def f(self):\n        {body}\n"), None);
        fa.sub_return_type_at_arity("f", Some(0)).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    assert_eq!(returned("return self.pet"), "Dog|None");
    assert_eq!(returned("return self.pet if self.pet is not None else Dog()"), "Dog");
}

/// A `match` runs one case: each starts from the value the `match` was
/// entered with, and past it stands what each left, or, with no `case _`,
/// what stood before it.
#[test]
fn a_python_case_starts_from_the_match() {
    const SRC: &str = "class Dog: pass
class Cat: pass
class Hen: pass
def second(a):
    q = Dog()
    match a:
        # why
        case 1:
            q = Cat()
        case [x, y] if x:
            return q
def third(a):
    q = Dog()
    match a:
        case 1:
            q = Cat()
        case 2:
            q = Hen()
        case Dog():
            return q
def past(a):
    q = Dog()
    match a:
        case 1:
            q = Cat()
        case 2:
            q = Hen()
    return q
def every(a):
    q = Dog()
    match a:
        case 1:
            q = Cat()
        case _:
            q = Hen()
    return q
";
    let fa = py_in(SRC, None);
    let ret = |f: &str| fa.sub_return_type_at_arity(f, Some(1)).map(|t| fa.render_type(&t));
    assert_eq!(ret("second").as_deref(), Some("Dog"));
    assert_eq!(ret("third").as_deref(), Some("Dog"));
    assert_eq!(ret("past").as_deref(), Some("Cat|Dog|Hen"));
    assert_eq!(ret("every").as_deref(), Some("Cat|Hen"));
}

/// A function is filed under its module, so an import names one and a
/// same-named function of another module is never read for it.
#[cfg(feature = "python")]
mod a_function_is_its_modules {
    use super::*;
    use crate::index::module_index::ModuleIndex;
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, CandidateSet, OverrideScope, RefLocation};

    const FILES: &[(&str, &str)] = &[
        ("pkg/__init__.py", "from .core import load, Box\n"),
        ("pkg/core.py", "def load():\n    return 'x'\n\nclass Box:\n    pass\n"),
        ("aaa.py", "def load():\n    return 1\n\ndef callable(x):\n    return 1\n"),
        ("two.py", "from pkg import load\nload()\n"),
        ("use.py", "from pkg.core import load\nfrom pkg import load as again, Box\nfrom gone import load as lost\na = load()\nb = again()\nc = Box()\nd = lost()\ne = callable(a)\n"),
    ];

    fn project(tag: &str) -> (Tree, ModuleIndex) {
        project_of(tag, FILES)
    }

    fn project_of(tag: &str, files: &[(&str, &str)]) -> (Tree, ModuleIndex) {
        let t = Tree::new(tag, files);
        let idx = ModuleIndex::new_for_test();
        let driver = crate::build::language_driver::LanguageRegistry::compiled().for_path(std::path::Path::new("x.py")).unwrap();
        for (rel, src) in files {
            let p = t.0.join(rel);
            idx.insert_workspace_for_test(p.clone(), driver.analyze_with_path(src, Some(&p)));
        }
        (t, idx)
    }

    fn ask<T>((t, idx): &(Tree, ModuleIndex), file: &str, row: usize, column: usize, f: impl FnOnce(&CandidateSet) -> T) -> T {
        let path = t.0.join(file);
        let fa = idx.workspace_file_for_test(&path).unwrap();
        let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path));
        f(&resolve(&OpenDocs::new(), &fa, key, Point { row, column }, Some(idx), OverrideScope::default()))
    }

    fn sites(locs: impl IntoIterator<Item = RefLocation>) -> Vec<(String, usize, usize)> {
        let site = |l: RefLocation| {
            let FileKey::Path(p) = &l.key else { panic!("a workspace file") };
            (p.file_name().unwrap().to_string_lossy().to_string(), l.span.start.row, l.span.start.column)
        };
        let mut out: Vec<_> = locs.into_iter().map(site).collect();
        out.sort();
        out
    }

    fn site(file: &str, row: usize, column: usize) -> (String, usize, usize) {
        (file.to_string(), row, column)
    }

    #[test]
    fn a_call_lands_in_the_module_its_import_names() {
        let p = project("fndefs");
        let defs = |row| ask(&p, "use.py", row, 4, |set| sites(set.definitions()));
        assert_eq!(defs(3), [site("core.py", 0, 4)]);
        assert_eq!(defs(4), [site("core.py", 0, 4)], "through the package that re-exports it");
        assert_eq!(defs(5), [site("core.py", 3, 6)], "a class it re-exports");
    }

    /// What nothing indexed declares is not answered by a namesake: a
    /// module that isn't there, a function of the language's own.
    #[test]
    fn a_namesake_never_stands_in() {
        let p = project("fnnamesake");
        for row in [6, 7] {
            assert_eq!(ask(&p, "use.py", row, 4, |set| sites(set.definitions())), [], "row {row}");
        }
        assert!(widening_codes(&p.1, &p.0 .0.join("use.py")).is_empty());
    }

    #[test]
    fn a_call_gives_what_that_module_s_function_returns() {
        let p = project("fntypes");
        let held = |var: &str| {
            ask(&p, "use.py", 7, 0, |set| {
                let at = crate::model::witnesses::ReadPoint::position(Point { row: 8, column: 0 });
                let ty = set.origin_analysis().variable_type_whole(var, at, set.scoped_index());
                ty.map(|t| crate::model::file_analysis::format_inferred_type(&t))
            })
        };
        assert_eq!(held("a").as_deref(), Some("String"));
        assert_eq!(held("b").as_deref(), Some("String"));
        assert_eq!(held("c").as_deref(), Some("pkg.core.Box"));
        assert_eq!(held("d"), None);
    }

    #[test]
    fn references_and_rename_keep_namesakes_apart() {
        let p = project("fnrefs");
        assert_eq!(ask(&p, "aaa.py", 0, 4, |set| sites(set.references())), [site("aaa.py", 0, 4)]);
        let uses = [
            site("__init__.py", 0, 18),
            site("core.py", 0, 4),
            site("two.py", 0, 16),
            site("two.py", 1, 0),
            site("use.py", 0, 21),
            site("use.py", 3, 4),
        ];
        assert_eq!(ask(&p, "pkg/core.py", 0, 4, |set| sites(set.references())), uses);
        let renamed = ask(&p, "pkg/core.py", 0, 4, |set| sites(set.rename_edits("read").unwrap().into_iter().map(|(l, _)| l)));
        assert_eq!(renamed, uses);
    }

    /// `from .a import *` makes each name of `a` one of the module's own, for
    /// the code in it and for whoever imports the module. The last such import
    /// wins, a name imported alone wins over it, and one that comes back to
    /// itself ends.
    #[test]
    fn an_import_of_everything_brings_a_module_s_names() {
        let files = [
            ("forms/__init__.py", "from .fields import *\nfrom .widgets import *\nfrom .fields import media\n"),
            ("forms/fields.py", "from . import *\ndef make():\n    return 1\ndef both():\n    return 1\ndef media():\n    return 1\n"),
            ("forms/widgets.py", "def both():\n    return 'w'\ndef media():\n    return 'w'\nclass Input:\n    pass\n"),
            ("aaa.py", "def make():\n    return 'no'\nclass Input:\n    pass\n"),
            ("use.py", "from forms import *\nfrom forms import Input as I\na = make()\nb = both()\nc = media()\nd = Input()\ne = I()\nf = gone()\n"),
        ];
        let p = project_of("fnstar", &files);
        let defs = |row| ask(&p, "use.py", row, 4, |set| sites(set.definitions()));
        assert_eq!(defs(2), [site("fields.py", 1, 4)]);
        assert_eq!(defs(3), [site("widgets.py", 0, 4)], "the last import's");
        assert_eq!(defs(4), [site("fields.py", 5, 4)], "the one imported by name");
        assert_eq!(defs(5), [site("widgets.py", 4, 6)]);
        assert_eq!(defs(6), [site("widgets.py", 4, 6)]);
        assert_eq!(defs(7), []);
        assert!(widening_codes(&p.1, &p.0 .0.join("use.py")).is_empty());
        assert_eq!(ask(&p, "forms/fields.py", 1, 4, |set| sites(set.references())), [site("fields.py", 1, 4), site("use.py", 2, 4)]);
    }

    const EITHER: &[(&str, &str)] = &[
        ("fast.py", "def loads(s):\n    return 1\n"),
        ("slow.py", "def loads(s):\n    return 'x'\n"),
        ("compat.py", "try:\n    from fast import loads\nexcept ImportError:\n    from slow import loads\nv = loads('x')\n"),
        ("app.py", "from compat import loads\nv = loads('x')\n"),
        ("own.py", "try:\n    from fast import loads\nexcept ImportError:\n    def loads(s):\n        return 'x'\nv = loads('x')\n"),
        ("lone.py", "try:\n    from orjson import loads\nexcept ImportError:\n    from slow import loads\nv = loads('x')\n"),
        ("known.py", "if quick:\n    from fast import loads\n    v = loads('x')\nfrom slow import loads\nw = loads('x')\n"),
    ];

    /// A name imported on the paths of a branch may be any of them, for the
    /// code after it and for whoever imports it from there.
    #[test]
    fn a_name_imported_on_either_path_lands_in_each() {
        let p = project_of("fneither", EITHER);
        let defs = |file, row, column| ask(&p, file, row, column, |set| sites(set.definitions()));
        let both = [site("fast.py", 0, 4), site("slow.py", 0, 4)];
        assert_eq!(defs("compat.py", 4, 4), both);
        assert_eq!(defs("app.py", 1, 4), both);
        assert_eq!(defs("own.py", 5, 4), [site("fast.py", 0, 4), site("own.py", 3, 8)]);
        assert_eq!(defs("compat.py", 1, 22), [site("fast.py", 0, 4)], "the import itself names one");
    }

    /// On the path that imports it, and after an import that always runs,
    /// the name is that one.
    #[test]
    fn a_name_whose_import_has_run_is_that_one() {
        let p = project_of("fnhasrun", EITHER);
        let defs = |row, column| ask(&p, "known.py", row, column, |set| sites(set.definitions()));
        assert_eq!(defs(2, 8), [site("fast.py", 0, 4)]);
        assert_eq!(defs(4, 4), [site("slow.py", 0, 4)]);
    }

    /// Each says what it gives, and neither is proof of what a run gives.
    #[test]
    fn a_name_imported_on_either_path_is_typed_by_each() {
        let p = project_of("fneithertype", EITHER);
        for (file, row, says) in [("compat.py", 4, "Numeric|String|…"), ("app.py", 1, "Numeric|String|…"), ("lone.py", 4, "String|…")] {
            let held = ask(&p, file, row, 0, |set| {
                let at = crate::model::witnesses::ReadPoint::position(Point { row: row + 1, column: 0 });
                let ty = set.origin_analysis().variable_type_whole("v", at, set.scoped_index());
                ty.map(|t| crate::model::file_analysis::format_inferred_type(&t))
            });
            assert_eq!(held.as_deref(), Some(says), "{file}");
        }
    }

    #[test]
    fn a_call_on_either_path_is_a_use_of_each() {
        let p = project_of("fneitherrefs", EITHER);
        let refs = |file| ask(&p, file, 0, 4, |set| sites(set.references()));
        let slow = [
            site("app.py", 0, 19),
            site("app.py", 1, 4),
            site("compat.py", 3, 21),
            site("compat.py", 4, 4),
            site("known.py", 3, 17),
            site("known.py", 4, 4),
            site("lone.py", 3, 21),
            site("lone.py", 4, 4),
            site("slow.py", 0, 4),
        ];
        assert_eq!(refs("slow.py"), slow);
        let fast = [
            site("app.py", 0, 19),
            site("app.py", 1, 4),
            site("compat.py", 1, 21),
            site("compat.py", 4, 4),
            site("fast.py", 0, 4),
            site("known.py", 1, 21),
            site("known.py", 2, 8),
            site("own.py", 1, 21),
            site("own.py", 5, 4),
        ];
        assert_eq!(refs("fast.py"), fast);
    }
}
