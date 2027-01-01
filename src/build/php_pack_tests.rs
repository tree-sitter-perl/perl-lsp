//! The PHP pack: namespaces, class declarations and the file's use-map.

#[cfg(feature = "php")]
use crate::solver::graph::Beside;
use crate::model::file_analysis::{Acquire, InferredType, ObjectOf};
use super::*;
use crate::build::packs::php_pack;
use crate::model::file_analysis::{FileAnalysis, SymKind};

#[cfg(feature = "php")]
fn php(src: &str) -> FileAnalysis {
    crate::build::language_driver::LanguageRegistry::compiled()
        .for_path(std::path::Path::new("t.php"))
        .unwrap()
        .analyze(src)
}

/// (name, package) of every symbol of `kind`, in source order.
fn declared(fa: &FileAnalysis, kind: SymKind) -> Vec<(String, Option<String>)> {
    fa.symbols()
        .iter()
        .filter(|s| s.kind == kind)
        .map(|s| (s.name.clone(), s.package.clone()))
        .collect()
}

fn owned(pairs: &[(&str, Option<&str>)]) -> Vec<(String, Option<String>)> {
    pairs.iter().map(|(n, p)| (n.to_string(), p.map(str::to_string))).collect()
}

#[cfg(feature = "php")]
#[test]
fn a_class_is_filed_under_its_namespace() {
    let fa = php("<?php
namespace App\\Models;

class User {}
interface Contract {}
trait Greets {}
");
    assert_eq!(declared(&fa, SymKind::Package), owned(&[("App\\Models", None)]));
    assert_eq!(
        declared(&fa, SymKind::Class),
        owned(&[
            ("App\\Models\\User", Some("App\\Models")),
            ("App\\Models\\Contract", Some("App\\Models")),
            ("App\\Models\\Greets", Some("App\\Models")),
        ])
    );
    assert_eq!(fa.find_type_decl("App\\Models\\User").map(|s| s.start.row), Some(3));
}

#[cfg(feature = "php")]
#[test]
fn each_namespace_holds_until_the_next_and_a_braced_one_for_its_body() {
    let fa = php("<?php
class Bare {}
namespace A;
class X {}
namespace B;
class Y extends X {}
");
    assert_eq!(
        declared(&fa, SymKind::Class),
        owned(&[("Bare", None), ("A\\X", Some("A")), ("B\\Y", Some("B"))])
    );
    // an unimported leaf is the writing namespace's own class
    assert_eq!(fa.declared_parents("B\\Y"), ["B\\X"]);

    let fa = php("<?php
namespace A { class X {} }
namespace { class Y extends A\\X {} }
");
    assert_eq!(declared(&fa, SymKind::Class), owned(&[("A\\X", Some("A")), ("Y", None)]));
    assert_eq!(fa.declared_parents("Y"), ["A\\X"]);
}

#[cfg(feature = "php")]
#[test]
fn parents_resolve_through_the_use_map() {
    let fa = php("<?php
namespace App\\Models;

use Illuminate\\Database\\Eloquent\\Model;
use \\Vendor\\Pkg\\Speaker as Talks;
use App\\Contracts\\{Listener, Logger as Log};
use function App\\Helpers\\Countable;
use const App\\Limits\\Local;

class User extends Model implements Talks, Listener, Log, Countable, Local\\Thing {
    use HasNames, \\Traits\\Stamps;
}
interface Contract extends Listener {}
trait Greets { use Talks; }
");
    assert_eq!(
        fa.declared_parents("App\\Models\\User"),
        [
            // the order members are looked up in: traits before what is inherited
            "App\\Models\\HasNames",
            "Traits\\Stamps",
            "Illuminate\\Database\\Eloquent\\Model",
            "Vendor\\Pkg\\Speaker",
            "App\\Contracts\\Listener",
            "App\\Contracts\\Logger",
            // a function or constant import names no class
            "App\\Models\\Countable",
            "App\\Models\\Local\\Thing",
        ]
    );
    assert_eq!(fa.declared_parents("App\\Models\\Contract"), ["App\\Contracts\\Listener"]);
    assert_eq!(fa.declared_parents("App\\Models\\Greets"), ["Vendor\\Pkg\\Speaker"]);
}

#[cfg(feature = "php")]
#[test]
fn use_rows_and_aliases_are_the_files_use_map() {
    let fa = php("<?php
namespace App;

use Illuminate\\Support\\Collection;
use \\Vendor\\Pkg\\Speaker as Talks;
use App\\Contracts\\{Listener, Logger as Log, function helper};
use function App\\Helpers\\format;
use function App\\Helpers\\{wrap};
use const App\\Limits\\MAX;
");
    use crate::model::file_analysis::NameTable::{Class, Function};
    let rows: Vec<_> = fa
        .pack
        .use_rows
        .iter()
        .map(|r| (r.table.unwrap(), r.name.namespace.as_str(), r.name.leaf.as_str(), r.alias.as_deref()))
        .collect();
    assert_eq!(
        rows,
        [
            (Class, "Illuminate\\Support", "Collection", None),
            (Class, "Vendor\\Pkg", "Speaker", Some("Talks")),
            (Class, "App\\Contracts", "Listener", None),
            (Class, "App\\Contracts", "Logger", Some("Log")),
            (Function, "App\\Contracts", "helper", None),
            (Function, "App\\Helpers", "format", None),
            (Function, "App\\Helpers", "wrap", None),
            (crate::model::file_analysis::NameTable::Constant, "App\\Limits", "MAX", None),
        ]
    );
    // a use-map language's rows are not import paths
    assert!(fa.pack.include_directives.is_empty());

    // The model reads the same map the extractor resolved parents through.
    let end = tree_sitter::Point::new(9, 0);
    assert_eq!(fa.class_spelling_identity("Collection", end), "Illuminate\\Support\\Collection");
    assert_eq!(fa.class_spelling_identity("Talks", end), "Vendor\\Pkg\\Speaker");
    assert_eq!(fa.class_spelling_identity("Log", end), "App\\Contracts\\Logger");
    assert_eq!(fa.class_spelling_identity("Collection\\Item", end), "Illuminate\\Support\\Collection\\Item");
    // an aliased row binds its alias, never its own leaf
    assert_eq!(fa.class_spelling_identity("Speaker", end), "App\\Speaker");
    assert_eq!(fa.leaf_namespace("Listener").as_deref(), Some("App\\Contracts"));
}

#[cfg(feature = "php")]
#[test]
fn the_php_driver_serves_php_files() {
    use crate::build::language_driver::LanguageRegistry;
    let driver = LanguageRegistry::compiled()
        .for_path(std::path::Path::new("src/Models/User.php"))
        .expect("a .php file has a driver");
    assert_eq!(driver.id(), "php");
    let fa = driver.analyze("<?php\nnamespace App;\nuse Base\\Model;\nclass User extends Model {}\n");
    assert_eq!(fa.declared_parents("App\\User"), ["Base\\Model"]);
}

#[cfg(feature = "php")]
#[test]
fn the_class_keyword_or_modifier_is_its_flavour_flag() {
    use crate::model::file_analysis::SymbolFlags;
    let fa = php("<?php
abstract class Shape {}
final class Square {}
interface Drawable {}
trait Named {}
");
    let flags = |name: &str| fa.symbols().iter().find(|s| s.name == name).unwrap().flags;
    assert_eq!(flags("Shape"), SymbolFlags::ABSTRACT);
    assert_eq!(flags("Square"), SymbolFlags::empty());
    assert_eq!(flags("Drawable"), SymbolFlags::INTERFACE);
    assert_eq!(flags("Named"), SymbolFlags::TRAIT);
}

#[cfg(feature = "php")]
#[test]
fn parent_names_and_imported_leaves_are_class_references() {
    use crate::model::file_analysis::RefKind;
    let src = "<?php
namespace App;
use Lib\\Model;
use Lib\\Contracts\\{Speaker};
use function Lib\\helper;
class User extends Model implements Speaker, \\Countable, Sub\\Local {
    use Traits\\Stamps;
}
";
    let fa = php(src);
    let lines: Vec<&str> = src.lines().collect();
    // (written spelling, the token the span covers, the identity it names)
    let refs: Vec<(String, &str, String)> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::PackageRef))
        .map(|r| {
            let token = &lines[r.span.start.row][r.span.start.column..r.span.end.column];
            (r.target_name.clone(), token, fa.spelled_identity(r))
        })
        .collect();
    let want: Vec<(String, &str, String)> = [
        ("Model", "Model", "Lib\\Model"),
        ("Speaker", "Speaker", "Lib\\Contracts\\Speaker"),
        ("Model", "Model", "Lib\\Model"),
        ("Speaker", "Speaker", "Lib\\Contracts\\Speaker"),
        ("\\Countable", "Countable", "Countable"),
        ("Sub\\Local", "Local", "App\\Sub\\Local"),
        ("Traits\\Stamps", "Stamps", "App\\Traits\\Stamps"),
    ]
    .iter()
    .map(|(n, t, i)| (n.to_string(), *t, i.to_string()))
    .collect();
    assert_eq!(refs, want);
}

/// A `use function` / `use const` row binds in the function or constant
/// table, whether its keyword sits on the clause, on a whole group, or on
/// one clause of a group: it names no class, and an imported function's
/// leaf is a reference to that function.
#[cfg(feature = "php")]
#[test]
fn function_and_const_imports_bind_in_their_own_tables() {
    use crate::model::file_analysis::RefKind;
    let fa = php("<?php
namespace App;
use function Lib\\helper;
use const Lib\\LIMIT;
use function Lib\\Fns\\{wrap, unwrap};
use const Lib\\Limits\\{MAX};
use Lib\\Mixed\\{function f, const C, Klass};
");
    use crate::model::file_analysis::NameTable::{Class, Constant, Function};
    let rows: Vec<_> = fa.pack.use_rows.iter().map(|r| (r.table.unwrap(), r.name.identity("\\"))).collect();
    let row = |t, n: &str| (t, n.to_string());
    assert_eq!(
        rows,
        [
            row(Function, "Lib\\helper"),
            row(Constant, "Lib\\LIMIT"),
            row(Function, "Lib\\Fns\\wrap"),
            row(Function, "Lib\\Fns\\unwrap"),
            row(Constant, "Lib\\Limits\\MAX"),
            row(Function, "Lib\\Mixed\\f"),
            row(Constant, "Lib\\Mixed\\C"),
            row(Class, "Lib\\Mixed\\Klass"),
        ]
    );
    let refs = |kind: RefKind| -> Vec<(String, Option<String>)> {
        fa.refs()
            .iter()
            .filter(|r| r.kind == kind)
            .map(|r| (r.target_name.clone(), r.resolved_package().map(str::to_string)))
            .collect()
    };
    assert_eq!(refs(RefKind::PackageRef), [("Klass".to_string(), None)]);
    let lib = |ns: &str| Some(format!("Lib{ns}"));
    assert_eq!(
        refs(RefKind::ImportedName),
        [
            ("helper".to_string(), lib("")),
            ("wrap".to_string(), lib("\\Fns")),
            ("unwrap".to_string(), lib("\\Fns")),
            ("f".to_string(), lib("\\Mixed")),
        ]
    );
    // no class of the leaf's spelling is what the row binds
    assert_eq!(fa.class_spelling_identity("helper", tree_sitter::Point::new(7, 0)), "App\\helper");
}

/// A class's uses in another file are found by the identity they name:
/// goto-def from a parent clause lands on the declaration, and rename
/// rewrites the declaration, the import's leaf and the parent's leaf.
#[cfg(feature = "php")]
#[test]
fn a_class_renames_across_files_through_its_identity() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    use std::path::PathBuf;
    let src_model = "<?php\nnamespace Lib;\nclass Model {}\n";
    // `Other\Model` shares the leaf and must never be renamed with it.
    let src_user = "<?php\nnamespace App;\nuse Lib\\Model;\nclass User extends Model {}\nclass Twin extends Other\\Model {}\n";
    let (p_model, p_user) = (PathBuf::from("/fake/php/Lib/Model.php"), PathBuf::from("/fake/php/App/User.php"));

    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(p_model.clone(), php(src_model));
    idx.insert_workspace_for_test(p_user.clone(), php(src_user));
    let store = OpenDocs::new();

    let user = idx.workspace_file_for_test(&p_user).unwrap();
    let on_extends = tree_sitter::Point { row: 3, column: 21 };
    let cs = resolve(&store, &user, FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(p_user.clone())), on_extends, Some(&idx), OverrideScope::default());
    let defs = cs.definitions();
    assert!(
        defs.iter().any(|d| matches!(&d.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&p_model)) && d.span.start.row == 2),
        "gd lands on the declaration: {defs:?}"
    );

    let mut sites: Vec<(String, usize, usize)> = cs
        .rename_edits("Entity")
        .unwrap()
        .into_iter()
        .map(|(loc, _)| {
            let FileKey::Path(p) = &loc.key else { panic!() };
            (p.file_name().unwrap().to_string_lossy().to_string(), loc.span.start.row, loc.span.start.column)
        })
        .collect();
    sites.sort();
    assert_eq!(
        sites,
        [
            ("Model.php".to_string(), 2, 6),
            ("User.php".to_string(), 2, 8),
            ("User.php".to_string(), 3, 19),
        ]
    );
}

#[cfg(feature = "php")]
#[test]
fn an_aliased_imports_leaf_renames_the_imported_class() {
    use crate::model::file_analysis::RenameKind;
    // the file's own `Model` is a different class from the one it imports
    let fa = php("<?php\nnamespace App;\nuse Lib\\Model as Base;\nclass Model extends Base {}\n");
    let on_leaf = tree_sitter::Point { row: 2, column: 9 };
    assert!(matches!(
        fa.rename_kind_at(on_leaf, None),
        Some(RenameKind::Package(ref c)) if c == "Lib\\Model"
    ));
    assert_eq!(fa.declared_parents("App\\Model"), ["Lib\\Model"]);
}

/// A `use` row binds in the namespace section it is written in: two
/// sections of one file importing the same leaf from different places each
/// resolve their own, in either namespace form.
#[cfg(feature = "php")]
#[test]
fn each_namespace_section_resolves_through_its_own_use_rows() {
    use crate::model::file_analysis::RefKind;
    let braced = "<?php
namespace A {
    use X\\Model;
    class Foo extends Model {}
}
namespace B {
    use Y\\Model;
    class Bar extends Model {}
}
namespace {
    use Z\\Model;
}
namespace C {
    class Baz extends Model {}
}
";
    let statement = "<?php
namespace A;
use X\\Model;
class Foo extends Model {}
namespace B;
use Y\\Model;
class Bar extends Model {}
class Qux extends Foo {}
";
    for src in [braced, statement] {
        let fa = php(src);
        assert_eq!(fa.declared_parents("A\\Foo"), ["X\\Model"], "{src}");
        assert_eq!(fa.declared_parents("B\\Bar"), ["Y\\Model"], "{src}");
        // a row of the global section never reaches a named one
        if src == braced {
            assert_eq!(fa.declared_parents("C\\Baz"), ["C\\Model"]);
        } else {
            // a bare leaf resolves into the namespace in force at the site
            assert_eq!(fa.declared_parents("B\\Qux"), ["B\\Foo"]);
        }
        let spelled: Vec<(usize, String)> = fa
            .refs()
            .iter()
            .filter(|r| matches!(r.kind, RefKind::PackageRef) && r.target_name == "Model")
            .map(|r| (r.span.start.row, fa.spelled_identity(r)))
            .collect();
        let want: &[(usize, &str)] = if src == braced {
            &[(2, "X\\Model"), (3, "X\\Model"), (6, "Y\\Model"), (7, "Y\\Model"), (10, "Z\\Model"), (13, "C\\Model")]
        } else {
            &[(2, "X\\Model"), (3, "X\\Model"), (5, "Y\\Model"), (6, "Y\\Model")]
        };
        let want: Vec<(usize, String)> = want.iter().map(|(r, i)| (*r, i.to_string())).collect();
        assert_eq!(spelled, want, "{src}");
    }
}

/// Rename of a class reaches only the section that imports it: B's
/// same-leaf import of another class is left alone.
#[cfg(feature = "php")]
#[test]
fn a_rename_stays_in_the_section_that_imports_the_class() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    use std::path::PathBuf;
    let src_x = "<?php\nnamespace X;\nclass Model {}\n";
    let src_y = "<?php\nnamespace Y;\nclass Model {}\n";
    let src_user = "<?php\nnamespace A;\nuse X\\Model;\nclass Foo extends Model {}\nnamespace B;\nuse Y\\Model;\nclass Bar extends Model {}\n";
    let (p_x, p_y, p_user) = (
        PathBuf::from("/fake/php/X/Model.php"),
        PathBuf::from("/fake/php/Y/Model.php"),
        PathBuf::from("/fake/php/App/Both.php"),
    );
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(p_x.clone(), php(src_x));
    idx.insert_workspace_for_test(p_y.clone(), php(src_y));
    idx.insert_workspace_for_test(p_user.clone(), php(src_user));
    let store = OpenDocs::new();
    let user = idx.workspace_file_for_test(&p_user).unwrap();

    let edits_from = |row: usize| {
        let at = tree_sitter::Point { row, column: 19 };
        let cs = resolve(&store, &user, FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(p_user.clone())), at, Some(&idx), OverrideScope::default());
        let mut sites: Vec<(String, usize, usize)> = cs
            .rename_edits("Entity")
            .unwrap()
            .into_iter()
            .map(|(loc, _)| {
                let FileKey::Path(p) = &loc.key else { panic!() };
                let dir = p.parent().unwrap().file_name().unwrap().to_string_lossy().to_string();
                (dir, loc.span.start.row, loc.span.start.column)
            })
            .collect();
        sites.sort();
        sites
    };
    let s = |d: &str, r: usize, c: usize| (d.to_string(), r, c);
    assert_eq!(edits_from(3), [s("App", 2, 6), s("App", 3, 18), s("X", 2, 6)]);
    assert_eq!(edits_from(6), [s("App", 5, 6), s("App", 6, 18), s("Y", 2, 6)]);
}

#[cfg(feature = "php")]
#[test]
fn functions_and_methods_are_callables_of_their_namespace_and_class() {
    let fa = php("<?php
namespace App;

function helper() {}

class User {
    public function name() { $local = 1; }
}
");
    assert_eq!(declared(&fa, SymKind::Sub), owned(&[("helper", Some("App"))]));
    assert_eq!(declared(&fa, SymKind::Method), owned(&[("name", Some("App\\User"))]));
    // a body's variables are not members of the class
    assert!(fa.symbols().iter().all(|s| s.kind != SymKind::Field));
}

#[cfg(feature = "php")]
#[test]
fn what_the_document_states_about_a_method_is_its_flag() {
    use crate::model::file_analysis::SymbolFlags as F;
    let fa = php("<?php
abstract class Repo {
    public function __construct() {}
    static private function make() {}
    protected static function find() {}
    abstract public function save();
    public function plain() {}
}
interface Store { public function load(); }
class Magic { public function __call($n, $a) {} }
trait Proxy { public function __get($n) {} }
");
    let flags = |name: &str| fa.symbols().iter().find(|s| s.name.ends_with(name)).unwrap().flags;
    // the runtime calls `__construct`, as it does every `__` method
    assert_eq!(flags("__construct"), F::CONSTRUCTOR | F::HOOK);
    assert_eq!(flags("__call"), F::HOOK);
    assert_eq!(flags("make"), F::STATIC | F::PRIVATE);
    assert_eq!(flags("find"), F::STATIC | F::PROTECTED);
    assert_eq!(flags("save"), F::ABSTRACT | F::CONTRACT);
    assert_eq!(flags("plain"), F::empty());
    assert_eq!(flags("load"), F::CONTRACT);
    assert!(fa.symbols().iter().find(|s| s.name == "__construct").unwrap().is_constructor());
    // a catch-all member is a fact about the class that declares it
    assert_eq!(flags("Magic"), F::DYNAMIC_MEMBERS);
    assert_eq!(flags("Proxy"), F::TRAIT | F::DYNAMIC_MEMBERS);
    assert_eq!(flags("Repo"), F::ABSTRACT);
}

#[cfg(feature = "php")]
#[test]
fn an_interface_or_abstract_class_is_a_role_its_contracts_require() {
    let fa = php("<?php
namespace App;

interface Store { public function load(); public function save(); }
abstract class Base implements Store {
    public function load() {}
    abstract protected function key();
}
class Disk extends Base {
    public function save() {}
}
class Broken implements Store {
    public function load() {}
}
");
    assert!(fa.is_role_package("App\\Store"));
    assert!(fa.is_role_package("App\\Base"));
    assert!(!fa.is_role_package("App\\Disk"));
    assert_eq!(fa.role_requires("App\\Store"), ["load", "save"]);
    assert_eq!(fa.role_requires("App\\Base"), ["key"]);
    // Disk gets `load` from Base and states `save`, but nothing provides
    // Base's `key`; Broken provides `load` and not `save`. A contract never
    // provides itself, so Store's own declarations satisfy nothing.
    let mut missing: Vec<(String, String, String)> = fa
        .unfulfilled_role_requires(None)
        .into_iter()
        .map(|u| (u.package, u.role, u.name))
        .collect();
    missing.sort();
    let row = |p: &str, r: &str, n: &str| (p.to_string(), r.to_string(), n.to_string());
    assert_eq!(
        missing,
        vec![row("App\\Broken", "App\\Store", "save"), row("App\\Disk", "App\\Base", "key")]
    );
}

const MEMBERS: &str = "<?php
namespace App;

use Lib\\Clock;

class Order {
    public int $total = 0, $count;
    protected static ?Clock $clock;
    private readonly string $id;
    var $legacy;
    public int|string $key;
    public function name() {}
    public string $name;
    public function __construct(private Clock $made, public readonly int &$qty = 1, $plain = 0) {}
}
";

/// A property is a member of its class under its bare name; the `$` it is
/// declared with is its listed spelling, and the name token alone is the
/// span a rename rewrites.
#[cfg(feature = "php")]
#[test]
fn properties_are_members_of_their_class() {
    use crate::model::file_analysis::SymbolFlags as F;
    let fa = php(MEMBERS);
    assert_eq!(
        declared(&fa, SymKind::Field),
        owned(&[
            ("total", Some("App\\Order")),
            ("count", Some("App\\Order")),
            ("clock", Some("App\\Order")),
            ("id", Some("App\\Order")),
            ("legacy", Some("App\\Order")),
            ("key", Some("App\\Order")),
            ("name", Some("App\\Order")),
            ("made", Some("App\\Order")),
            ("qty", Some("App\\Order")),
        ])
    );
    let field = |name: &str| fa.symbols().iter().find(|s| s.kind == SymKind::Field && s.name == name).unwrap();
    assert_eq!(field("total").flags, F::empty());
    assert_eq!(field("clock").flags, F::STATIC | F::PROTECTED);
    assert_eq!(field("made").flags, F::PRIVATE);
    assert_eq!(field("qty").flags, F::READONLY);
    assert_eq!(field("id").flags, F::PRIVATE | F::READONLY);
    assert_eq!(field("id").attributes, ["readonly"]);
    assert_eq!(field("qty").attributes, ["readonly"]);
    assert_eq!(field("count").presentation.label(), Some("$count"));
    assert_eq!(field("qty").presentation.label(), Some("$qty"));
    let at = |s: &crate::model::file_analysis::Span| (s.start.row, s.start.column, s.end.column);
    assert_eq!(at(&field("count").selection_span), (6, 28, 33));
    assert_eq!(at(&field("qty").selection_span), (13, 75, 78));
    // a promoted property belongs to the class body, not the constructor
    let class_body = field("total").scope;
    assert_eq!(field("made").scope, class_body);
    assert_eq!(field("qty").scope, class_body);
}

/// A declared type is the member's value, read where a member access
/// reads it; a class spelling resolves through the use-map. A property and
/// a method of one name are separate families.
#[cfg(feature = "php")]
#[test]
fn a_declared_property_type_is_the_members_value() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php(MEMBERS);
    let order = T::ClassName("App\\Order".into());
    let value = |m: &str| fa.field_value_type(&order, m, None, crate::model::file_analysis::MemberKind::VALUE);
    // A static property answers an ask in its own namespace (`Order::$clock`).
    let statics = crate::model::file_analysis::MemberKind {
        mode: crate::model::file_analysis::MemberMode::Value,
        spaces: Some(crate::model::file_analysis::SpaceAsk {
            search: crate::model::file_analysis::SpaceSet::of(fa.member_spaces().id_of("static_property").unwrap()),
            illegal: Default::default(),
        }),
    };
    let static_value = |m: &str| fa.field_value_type(&order, m, None, statics);
    assert_eq!(value("clock"), None, "`->` reaches no static property");
    assert_eq!(value("total"), Some(T::Numeric));
    assert_eq!(value("count"), Some(T::Numeric));
    assert_eq!(value("id"), Some(T::String));
    assert_eq!(value("name"), Some(T::String));
    let or = |a: T, b: T| crate::model::file_analysis::join_all(&[a, b], &crate::model::file_analysis::Unordered);
    assert_eq!(static_value("clock"), or(T::ClassName("Lib\\Clock".into()), T::Undef), "`?T` is `T|null`");
    assert_eq!(value("made"), Some(T::ClassName("Lib\\Clock".into())));
    assert_eq!(value("qty"), Some(T::Numeric));
    assert_eq!(value("legacy"), None);
    assert_eq!(value("key"), or(T::Numeric, T::String), "a union is the join of its arms");
    assert_eq!(value("plain"), None, "a plain parameter is no property");
}

/// A type with a part that can't be read types nothing rather than claiming
/// the parts that can.
#[cfg(feature = "php")]
#[test]
fn a_type_with_an_unreadable_arm_types_nothing() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php("<?php
class Box {
    public static&Countable $both;
    public (A&object)|null $group;
    public object|string $mixed;
    public array|string $listed;
    public ?string $maybe;
}
");
    let boxed = T::ClassName("Box".into());
    let value = |m: &str| fa.field_value_type(&boxed, m, None, crate::model::file_analysis::MemberKind::VALUE);
    assert_eq!(value("both"), None);
    assert_eq!(value("group"), None);
    assert_eq!(value("mixed"), None);
    // An array arm reads as the map it is.
    assert_eq!(value("listed"), crate::model::file_analysis::join_all(&[T::HashRef, T::String], &crate::model::file_analysis::Unordered));
    let maybe = value("maybe");
    assert_eq!(maybe, crate::model::file_analysis::join_all(&[T::String, T::Undef], &crate::model::file_analysis::Unordered));
    assert_eq!(fa.render_type(&maybe.unwrap()), "string|null", "a nullable reads in PHP's words");
}

const WRITTEN: &str = "<?php
namespace App;
use Lib\\Clock;
class Node {
    private Clock&\\Countable $both;
    function both(Clock&Node $x) { return $x; }
    function group(): (Clock&Node)|null {}
    function of() { return $this->both; }
    function text(string $m = null) { return $m; }
    function none(string $m = null) { if ($m === null) { return $m; } return 1; }
    function own(self $n = NULL) { return $n; }
    function mine(?self $n) { if ($n === null) { return $n; } return 1; }
    function plain(string $m = 'a') { return $m; }
    function hop() { }
    function use(Clock&Node $x) { $x->hop(); }
}
";

/// `A&B` is an object of both classes, each read through the file's `use`
/// lines, and a parameter whose default is null takes null whatever its type
/// says, so a null test of one leaves null.
#[cfg(feature = "php")]
#[test]
fn a_written_type_says_every_class_and_whether_it_takes_null() {
    let fa = php(WRITTEN);
    let ret = |m: &str| fa.find_method_return_type("App\\Node", m, None, None).map(|t| fa.render_type(&t));
    assert_eq!(ret("both").as_deref(), Some("App\\Node&Lib\\Clock"));
    assert_eq!(ret("group").as_deref(), Some("App\\Node&Lib\\Clock|null"));
    assert_eq!(ret("of").as_deref(), Some("Countable&Lib\\Clock"));
    assert_eq!(ret("text").as_deref(), Some("string|null"));
    assert_eq!(ret("none").as_deref(), Some("int|float|null"), "the string is tested away");
    assert_eq!(ret("own").as_deref(), Some("App\\Node|null"));
    assert_eq!(ret("mine").as_deref(), Some("int|float|null"), "so is the class");
    assert_eq!(ret("plain").as_deref(), Some("string"));
    let ws = Workspace::new(&[("/w/node.php", WRITTEN)]);
    assert_eq!(ws.defs("node.php", "$x->hop()", 4), [site("node.php", 13, 13)]);
}

#[cfg(feature = "php")]
#[test]
fn the_outline_lists_properties_under_their_class() {
    let fa = php(MEMBERS);
    let outline = fa.document_symbols();
    let class = outline
        .iter()
        .flat_map(|o| std::iter::once(o).chain(&o.children))
        .find(|o| o.name.ends_with("Order"))
        .unwrap();
    let names: Vec<&str> = class.children.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        ["$total", "$count", "$clock", "$id", "$legacy", "$key", "name", "$name", "__construct", "$made", "$qty"]
    );
    let ctor = class.children.iter().find(|c| c.name == "__construct").unwrap();
    assert!(ctor.children.is_empty(), "the constructor lists none of its promoted properties");
}

/// A hover quotes the line that names the declaration, not the attribute
/// above it.
#[cfg(feature = "php")]
#[test]
fn a_function_with_an_attribute_hovers_by_its_own_line() {
    const SRC: &str = "<?php\n#[Pure]\nfunction one(int $a): int {}\nclass K {\n    #[Pure]\n    public function two(int $a): int {}\n}\none(1);\n(new K)->two(1);\n";
    let ws = Workspace::new(&[("/w/a.php", SRC)]);
    let hover = |needle: &str| ws.ask("a.php", needle, 0, |cs| crate::lsp::symbols::pack_hover_markdown(cs, "php")).unwrap();
    assert!(hover("one(1)").starts_with("```php\nfunction one(int $a): int {}\n```"), "{}", hover("one(1)"));
    assert!(hover("two(1)").starts_with("```php\npublic function two(int $a): int {}\n```"), "{}", hover("two(1)"));
}

/// A class whose line declares no constructor still constructs: the hover
/// says what it takes, a jump goes to the class, and nothing is there under
/// the name `__construct`. A constructor a parent declares is the one it runs.
#[cfg(feature = "php")]
#[test]
fn a_class_with_no_constructor_has_the_one_php_gives_it() {
    const SRC: &str = "<?php
class Plain { function up() { parent::__construct(); } }
class Kid extends Plain { function make() { parent::__construct(); } }
class Made { function __construct(int $n) {} }
class Child extends Made {}
$p = new Plain();
$k = new Kid();
$c = new Child(1);
$p->__construct();
";
    let ws = Workspace::new(&[("/w/a.php", SRC)]);
    let hover = |needle: &str| ws.ask("a.php", needle, 4, |cs| crate::lsp::symbols::pack_hover_markdown(cs, "php")).unwrap();
    let given = |class: &str| format!("```php\n{class}()\n```\n\n*class {class}*\n\nNo class here declares a constructor, so this one takes nothing.");
    assert!(hover("new Plain").ends_with(&given("Plain")), "{}", hover("new Plain"));
    assert!(hover("new Kid").ends_with(&given("Kid")), "{}", hover("new Kid"));
    assert!(hover("new Child").contains("function __construct(int $n)"), "{}", hover("new Child"));
    assert_eq!(ws.defs("a.php", "new Plain", 4), [("a.php".to_string(), 1, 6)]);
    assert_eq!(
        unknown_names(&[], SRC),
        [
            "2: Warning: '__construct' is not defined in Plain",
            "8: Warning: '__construct' is not defined in Plain",
        ]
    );
}

/// A property's hover names it as it is listed, `$` and all.
#[cfg(feature = "php")]
#[test]
fn a_property_hovers_by_its_listed_name() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let path = std::path::PathBuf::from("/fake/php/App/Order.php");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(path.clone(), php(MEMBERS));
    let file = idx.workspace_file_for_test(&path).unwrap();
    let store = OpenDocs::new();
    let at = tree_sitter::Point { row: 6, column: 17 };
    let cs = resolve(&store, &file, FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(path)), at, Some(&idx), OverrideScope::default()).with_source(MEMBERS);
    let hover = crate::lsp::symbols::pack_hover_markdown(&cs, "php").unwrap();
    assert!(hover.contains("\n$total: "), "{hover}");
}

/// Rename from a property's declaration rewrites its bare name, never the
/// `$` (a typed `$` is the sigil, not part of the name), and never the
/// method that shares the name.
#[cfg(feature = "php")]
#[test]
fn a_property_renames_from_its_declaration() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    use std::path::PathBuf;
    let path = PathBuf::from("/fake/php/App/Order.php");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(path.clone(), php(MEMBERS));
    let store = OpenDocs::new();
    let file = idx.workspace_file_for_test(&path).unwrap();
    let edits_from = |row: usize, column: usize| {
        let at = tree_sitter::Point { row, column };
        let cs = resolve(&store, &file, FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(path.clone())), at, Some(&idx), OverrideScope::default());
        let mut sites: Vec<(usize, usize, usize, String)> = cs
            .rename_edits("$label")
            .unwrap()
            .into_iter()
            .map(|(loc, text)| (loc.span.start.row, loc.span.start.column, loc.span.end.column, text))
            .collect();
        sites.sort();
        sites
    };
    let edit = |r: usize, c: usize, e: usize| (r, c, e, "label".to_string());
    assert_eq!(edits_from(12, 20), [edit(12, 19, 23)]);
    assert_eq!(edits_from(13, 48), [edit(13, 47, 51)]);
    assert_eq!(edits_from(11, 21), [edit(11, 20, 24)], "the method keeps to its family");
}

/// Rename edits from `at` in a one-file workspace, as (row, start, end),
/// through the driver that serves the file's language.
#[cfg(any(feature = "php", feature = "cpp"))]
fn renames_in(file: &str, src: &str, row: usize, column: usize) -> Vec<(usize, usize, usize)> {
    use crate::build::language_driver::LanguageRegistry;
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let path = std::path::PathBuf::from(file);
    let fa = LanguageRegistry::compiled().for_path(&path).unwrap().analyze(src);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(path.clone(), fa);
    let store = OpenDocs::new();
    let file = idx.workspace_file_for_test(&path).unwrap();
    let at = tree_sitter::Point { row, column };
    let cs = resolve(&store, &file, FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(path.clone())), at, Some(&idx), OverrideScope::default());
    let mut sites: Vec<(usize, usize, usize)> = cs
        .rename_edits("renamed")
        .unwrap()
        .into_iter()
        .map(|(loc, text)| {
            assert_eq!(text, "renamed");
            (loc.span.start.row, loc.span.start.column, loc.span.end.column)
        })
        .collect();
    sites.sort();
    sites
}

#[cfg(feature = "php")]
fn renames(src: &str, row: usize, column: usize) -> Vec<(usize, usize, usize)> {
    renames_in("/fake/php/App/One.php", src, row, column)
}

const PARAMS: &str = "<?php
namespace App;

use Lib\\Clock;

function tick(?Clock $at, int|Clock $n = 1, &$out, Clock ...$rest) {
    return $at;
}
class Timer {
    public function start(Clock $c) { $c; $at; return fn(int $c) => $c; }
}
";

/// A parameter is a local of its callable under the name after its `$`;
/// a closure's parameters are the closure's.
#[cfg(feature = "php")]
#[test]
fn parameters_are_locals_of_their_callable() {
    let fa = php(PARAMS);
    let locals: Vec<(String, usize)> = fa
        .symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Variable)
        .map(|s| (s.name.clone(), s.selection_span.start.column))
        .collect();
    let want: Vec<(String, usize)> =
        [("at", 22), ("n", 37), ("out", 46), ("rest", 61), ("c", 33), ("c", 62)]
            .iter()
            .map(|(n, c)| (n.to_string(), *c))
            .collect();
    assert_eq!(locals, want);
    let at = fa.symbols().iter().find(|s| s.name == "at").unwrap();
    assert!(fa.scope_within_sub_body(at.scope));
    let in_closure = fa.symbols().iter().filter(|s| s.name == "c" && s.kind == SymKind::Variable).map(|s| s.scope).collect::<Vec<_>>();
    assert_ne!(in_closure[0], in_closure[1], "the closure's parameter is its own");
    assert!(fa.document_symbols().iter().all(|o| o.name != "at" && o.name != "c"));
}

/// A declared type is the parameter's value from its binding site: a class
/// spelling resolves through the use-map, a union is the join of its arms.
#[cfg(feature = "php")]
#[test]
fn a_parameters_declared_type_is_its_value_in_the_body() {
    use crate::model::file_analysis::InferredType as T;
    use crate::model::witnesses::WitnessAttachment as WA;
    let fa = php(PARAMS);
    let body = tree_sitter::Point { row: 6, column: 12 };
    let clock = || T::ClassName("Lib\\Clock".into());
    let or = |a: T, b: T| crate::model::file_analysis::join_all(&[a, b], &crate::model::file_analysis::Unordered);
    assert_eq!(fa.inferred_type_via_bag("at", body), or(clock(), T::Undef));
    assert_eq!(fa.inferred_type_via_bag("n", body), or(T::Numeric, clock()));
    // A variadic's declared type is its elements'.
    assert_eq!(
        fa.inferred_type_via_bag("rest", body),
        Some(T::list_of(clock(), crate::model::file_analysis::ListForm::Ref))
    );
    let at = fa.symbols().iter().find(|s| s.name == "at").unwrap();
    let declared: Vec<_> = fa
        .witnesses
        .for_attachment(&WA::Place(Box::new(fa.declared_place(at.id))))
        .into_iter()
        .filter(|w| matches!(w.payload, crate::model::witnesses::WitnessPayload::Bound { .. }))
        .map(|w| w.span.start)
        .collect();
    assert_eq!(declared, [at.selection_span.start], "the bound stands at the binding site");
    // the read's value is the parameter's
    let read = crate::model::file_analysis::Span {
        start: tree_sitter::Point { row: 6, column: 11 },
        end: tree_sitter::Point { row: 6, column: 14 },
    };
    assert_eq!(fa.expr_type_at_span(read, None), or(clock(), T::Undef));
}

/// A use of `$x` in the body is a reference to the parameter: the name
/// token is the reference, so rename never touches the `$`. A read the
/// callable declares no parameter for binds to nothing.
#[cfg(feature = "php")]
#[test]
fn a_parameter_use_binds_to_the_parameter() {
    use crate::model::file_analysis::RefKind;
    let fa = php(PARAMS);
    let bound: Vec<(usize, usize, String)> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::Variable) && r.span.start.row > 5)
        .filter_map(|r| {
            let sym = fa.symbol(r.resolved_symbol()?);
            let decl = format!("{}@{}", sym.name, sym.selection_span.start.column);
            Some((r.span.start.row, r.span.start.column, decl))
        })
        .collect();
    let row = |r: usize, c: usize, s: &str| (r, c, s.to_string());
    assert!(bound.contains(&row(6, 12, "at@22")), "{bound:?}");
    assert!(bound.contains(&row(9, 39, "c@33")), "{bound:?}");
    assert!(bound.contains(&row(9, 69, "c@62")), "the closure's own: {bound:?}");
    assert!(!bound.iter().any(|(r, c, _)| (*r, *c) == (9, 43)), "`$at` in the method is not tick's");
}

#[cfg(feature = "php")]
#[test]
fn a_parameter_renames_by_its_name_token() {
    assert_eq!(renames(PARAMS, 6, 13), [(5, 22, 24), (6, 12, 14)]);
    assert_eq!(renames(PARAMS, 9, 39), [(9, 33, 34), (9, 39, 40)]);
}

const PROMOTED: &str = "<?php
class Order {
    public function __construct(private Clock $made) { $made->start(); }
    public function age() { return $this->made; }
}
";

/// A promoted constructor parameter is the property and the constructor's
/// local on one token, one declaration: rename from either side rewrites
/// the token, the body's uses and the property's reads alike.
#[cfg(feature = "php")]
#[test]
fn a_promoted_parameter_is_the_property_and_the_local_as_one() {
    let fa = php(PROMOTED);
    let field = fa.symbols().iter().find(|s| s.kind == SymKind::Field).unwrap();
    let local = fa.symbols().iter().find(|s| s.kind == SymKind::Variable && s.name == "made").unwrap();
    assert!(fa.declared_together(field).any(|t| t.id == local.id));
    assert!(fa.declared_together(local).any(|t| t.id == field.id));
    assert_eq!(field.selection_span, local.selection_span);
    assert_ne!(field.scope, local.scope, "the property is the class's, the local the constructor's");
}

#[cfg(feature = "php")]
#[test]
fn a_promoted_parameter_renames_as_one_from_either_side() {
    let both = [(2, 47, 51), (2, 56, 60), (3, 42, 46)];
    assert_eq!(renames(PROMOTED, 2, 48), both, "from the declaration");
    assert_eq!(renames(PROMOTED, 2, 57), both, "from a body use");
}

const BARE: &str = "<?php
class A {
    private int $x = 1;
    public function f() { return $x; }
    public function g(int $x) { return $x; }
}
trait T {
    private $y;
    public function h() { return $y; }
}
";

/// PHP names a property only through a receiver, so a method's bare `$x`
/// is a local of the method or nothing — never the property the class
/// body declares (`@scope.direct`).
#[cfg(feature = "php")]
#[test]
fn a_bare_variable_in_a_method_never_names_a_property() {
    use crate::model::file_analysis::RefKind;
    let fa = php(BARE);
    let bound = |row: usize, col: usize| {
        let r = fa
            .refs()
            .iter()
            .find(|r| matches!(r.kind, RefKind::Variable) && (r.span.start.row, r.span.start.column) == (row, col))
            .unwrap_or_else(|| panic!("a ref at {row}:{col}"));
        let bound = r.resolved_symbol().map(|id| (fa.symbol(id).kind, fa.symbol(id).selection_span.start.column));
        let named = fa
            .resolve_variable(&r.target_name, r.span.start)
            .map(|s| (s.kind, s.selection_span.start.column));
        assert_eq!(bound, named, "the bound ref and a by-name ask agree at {row}:{col}");
        bound
    };
    assert_eq!(bound(3, 34), None, "no local `$x`: the property is not in force");
    assert_eq!(bound(4, 40), Some((SymKind::Variable, 27)), "the parameter is");
    assert_eq!(bound(8, 34), None, "a trait's property neither");
}

/// The promoted pair still binds in its constructor: the token is the
/// constructor's local, and the local is in force in the constructor body.
#[cfg(feature = "php")]
#[test]
fn a_promoted_parameter_binds_in_its_constructor() {
    use crate::model::file_analysis::RefKind;
    let fa = php(PROMOTED);
    let local = fa.symbols().iter().find(|s| s.kind == SymKind::Variable && s.name == "made").unwrap();
    let r = fa
        .refs()
        .iter()
        .find(|r| matches!(r.kind, RefKind::Variable) && (r.span.start.row, r.span.start.column) == (2, 56))
        .unwrap();
    assert_eq!(r.resolved_symbol(), Some(local.id));
}

#[cfg(feature = "php")]
const UNBOUND: &str = "<?php
class C {
    public $x;
    public function foo() {}
    public function m() { return $x; }
    public function n() { return $foo; }
}
";

/// A token a query captured but nothing binds has no definition: the
/// by-word last resort is for tokens no query captures, so it never lands
/// a method's bare `$x` on the property, or a bare `$foo` on the method
/// its word spells.
#[cfg(feature = "php")]
#[test]
fn an_unbound_captured_token_has_no_definition() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let path = std::path::PathBuf::from("/fake/php/App/C.php");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(path.clone(), php(UNBOUND));
    let file = idx.workspace_file_for_test(&path).unwrap();
    let store = OpenDocs::new();
    let defs = |row: usize, column: usize| {
        let at = tree_sitter::Point { row, column };
        assert!(file.ref_at(at).is_some(), "a query captured {row}:{column}");
        resolve(&store, &file, FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(path.clone())), at, Some(&idx), OverrideScope::default())
            .with_source(UNBOUND)
            .definitions()
            .into_iter()
            .map(|l| (l.span.start.row, l.span.start.column))
            .collect::<Vec<_>>()
    };
    assert_eq!(defs(4, 34), [], "a bare `$x` is not the property");
    assert_eq!(defs(5, 34), [], "a bare `$foo` is not the method");
}

/// Every class a type position names is a class reference through the
/// use-map, so rename of the class rewrites property, parameter, nullable,
/// union, qualified and return spellings.
#[cfg(feature = "php")]
#[test]
fn class_names_in_type_positions_are_class_references() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    use std::path::PathBuf;
    let src_clock = "<?php\nnamespace Lib;\nclass Clock {}\n";
    let src_user = "<?php
namespace App;
use Lib\\Clock;
class Job {
    private ?Clock $clock;
    public function __construct(private Clock $made) {}
    public function at(Clock|int $c, \\Lib\\Clock $d, self $e): Clock { return $c; }
}
";
    let (p_clock, p_user) = (PathBuf::from("/fake/php/Lib/Clock.php"), PathBuf::from("/fake/php/App/Job.php"));
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(p_clock.clone(), php(src_clock));
    idx.insert_workspace_for_test(p_user.clone(), php(src_user));
    let store = OpenDocs::new();
    let clock = idx.workspace_file_for_test(&p_clock).unwrap();
    let at = tree_sitter::Point { row: 2, column: 7 };
    let cs = resolve(&store, &clock, FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(p_clock.clone())), at, Some(&idx), OverrideScope::default());
    let mut sites: Vec<(usize, usize)> = cs
        .rename_edits("Timer")
        .unwrap()
        .into_iter()
        .filter(|(loc, _)| matches!(&loc.key, FileKey::Path(p) if p.as_path() == p_user.as_path()))
        .map(|(loc, _)| (loc.span.start.row, loc.span.start.column))
        .collect();
    sites.sort();
    assert_eq!(sites, [(2, 8), (4, 13), (5, 40), (6, 23), (6, 42), (6, 62)]);
}

/// A sigil-less pack's local renames whole, its first letter included.
#[cfg(feature = "cpp")]
#[test]
fn a_cpp_local_renames_whole() {
    let src = "int f(int abc) {\n  return abc + 1;\n}\n";
    assert_eq!(renames_in("/fake/cpp/f.cpp", src, 1, 10), [(0, 10, 13), (1, 9, 12)]);
}

/// Where `needle` starts in `src`, `offset` bytes in.
#[cfg(any(feature = "php", feature = "cpp"))]
fn at(src: &str, needle: &str, offset: usize) -> tree_sitter::Point {
    let i = src.find(needle).unwrap_or_else(|| panic!("`{needle}` in the source")) + offset;
    let row = src[..i].matches('\n').count();
    tree_sitter::Point { row, column: i - src[..i].rfind('\n').map_or(0, |n| n + 1) }
}

/// A workspace of php files, asked as the editor asks: by file and point.
#[cfg(feature = "php")]
struct Workspace {
    idx: crate::index::module_index::ModuleIndex,
    store: crate::index::open_docs::OpenDocs,
    files: Vec<(std::path::PathBuf, &'static str)>,
}

/// (file name, row, start column) of each location, sorted.
#[cfg(feature = "php")]
type Sites = Vec<(String, usize, usize)>;

#[cfg(feature = "php")]
impl Workspace {
    fn new(files: &[(&str, &'static str)]) -> Self {
        let idx = crate::index::module_index::ModuleIndex::new_for_test();
        let files: Vec<_> = files.iter().map(|(p, src)| (std::path::PathBuf::from(p), *src)).collect();
        // Through the driver that serves the file, which stamps its
        // language: the pack's lexical lanes read it.
        let driver = crate::build::language_driver::LanguageRegistry::compiled();
        for (path, src) in &files {
            idx.insert_workspace_for_test(path.clone(), driver.for_path(path).unwrap().analyze(src));
        }
        Workspace { idx, store: crate::index::open_docs::OpenDocs::new(), files }
    }

    fn ask<T>(&self, file: &str, needle: &str, offset: usize, f: impl FnOnce(&crate::index::resolve::CandidateSet) -> T) -> T {
        use crate::index::open_docs::FileKey;
        use crate::index::resolve::{resolve, OverrideScope};
        let (path, src) = self.files.iter().find(|(p, _)| p.ends_with(file)).expect("a workspace file");
        let fa = self.idx.workspace_file_for_test(path).unwrap();
        let point = at(src, needle, offset);
        f(&resolve(&self.store, &fa, FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(path.clone())), point, Some(&self.idx), OverrideScope::default()).with_source(src))
    }

    fn sites(locs: impl IntoIterator<Item = crate::index::resolve::RefLocation>) -> Sites {
        use crate::index::open_docs::FileKey;
        let mut out: Sites = locs
            .into_iter()
            .map(|l| {
                let FileKey::Path(p) = &l.key else { panic!("a workspace file") };
                (p.file_name().unwrap().to_string_lossy().to_string(), l.span.start.row, l.span.start.column)
            })
            .collect();
        out.sort();
        out.dedup();
        out
    }

    fn defs(&self, file: &str, needle: &str, offset: usize) -> Sites {
        self.ask(file, needle, offset, |cs| Self::sites(cs.definitions()))
    }

    /// What `$it` holds after each line of `file` that writes it.
    fn held(&self, file: &str) -> Vec<String> {
        let (path, src) = self.files.iter().find(|(p, _)| p.ends_with(file)).expect("a workspace file");
        let fa = self.idx.workspace_file_for_test(path).unwrap();
        let after = src.lines().enumerate().filter(|(_, l)| l.starts_with("$it = ")).map(|(row, l)| tree_sitter::Point::new(row, l.len()));
        let seen = crate::model::file_analysis::ScopedLookup::for_origin(&self.idx, &fa, None, crate::build::language_driver::LanguageRegistry::pack_visibility(&fa.language));
        let held = |at| fa.variable_type_whole("it", crate::model::witnesses::ReadPoint::position(at), Some(&seen));
        after.map(|at| held(at).map_or_else(|| "unknown".to_string(), |t| fa.render_type(&t))).collect()
    }

    fn renames(&self, file: &str, needle: &str, offset: usize) -> Sites {
        self.ask(file, needle, offset, |cs| Self::sites(cs.rename_edits("renamed").unwrap().into_iter().map(|(l, _)| l)))
    }
}

#[cfg(feature = "php")]
fn site(file: &str, row: usize, column: usize) -> (String, usize, usize) {
    (file.to_string(), row, column)
}

const CALLS: &str = "<?php
namespace App;

class Clock { public function start() {} }

class Timer {
    public function __construct(private Clock $made) {}
    public static function make() {}
    public function name() {}
    public string $name;
    public function run(Clock $c, ?Timer $t, array $xs) {
        $c->start(1, ...$xs);
        $t?->name();
        $t?->name;
        $this->made->start();
        $this->name();
        self::make();
        static::make();
        Timer::make();
        \\App\\Timer::make();
        return fn() => $this->name;
    }
}
";

/// A member call is a call ref on the method's name token and an `Invoke`
/// on its receiver; a property read is a value ref and the receiver's
/// slot. Every member call dispatches on its receiver's value, and a
/// receiver that names its class (`$this`, `self`, `Timer`) has that class
/// as its value.
#[cfg(feature = "php")]
#[test]
fn member_calls_and_reads_name_their_member_on_the_receiver() {
    use crate::model::file_analysis::RefKind;
    use crate::model::witnesses::{CallArg, Callee, Lookup, WitnessPayload};
    let fa = php(CALLS);
    let members: Vec<(&str, usize, &str)> = fa
        .refs()
        .iter()
        .filter_map(|r| match r.kind {
            RefKind::MethodCall { .. } => Some(("call", r.span.start.row, r.target_name.as_str())),
            RefKind::FieldAccess { .. } => Some(("read", r.span.start.row, r.target_name.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        members,
        [
            ("call", 11, "start"),
            ("call", 12, "name"),
            ("read", 13, "name"),
            ("read", 14, "made"),
            ("call", 14, "start"),
            ("call", 15, "name"),
            ("call", 16, "make"),
            ("call", 17, "make"),
            ("call", 18, "make"),
            ("call", 19, "make"),
            ("read", 20, "name"),
        ]
    );
    let mut calls: Vec<(usize, String, Option<String>, Vec<bool>)> = fa
        .witnesses
        .all()
        .iter()
        .filter_map(|w| match &w.payload {
            WitnessPayload::Invoke { callee: Callee::Method { name, lookup, .. }, receiver, args, .. } => Some((
                w.span.start.row,
                name.clone(),
                {
                    use crate::model::witnesses::WitnessAttachment as WA;
                    match (lookup, receiver) {
                        (Lookup::Receiver, Some(WA::Expr(recv))) => {
                            // The class the call dispatches on: a `?Timer` receiver is
                            // `Timer|null`, and a call reaches the `Timer` arm.
                            fa.expr_type_at_span(*recv, None)
                                .and_then(|t| fa.dispatch_classes_of(&t, None).single().map(str::to_string))
                        }
                        // `self::m()` forwards: looked up from the class it
                        // names, run on the method's own receiver.
                        (Lookup::Named(class), Some(WA::Place(place))) => {
                            assert!(place.is_variable() && matches!(place.root, crate::model::file_analysis::Binding::Receiver(_)));
                            Some(class.clone())
                        }
                        other => panic!("unexpected call shape {other:?}"),
                    }
                },
                args.iter().flatten().map(|a| matches!(a, CallArg::Unpack { .. })).collect(),
            )),
            _ => None,
        })
        .collect();
    calls.sort();
    let timer = || Some("App\\Timer".to_string());
    let clock = || Some("App\\Clock".to_string());
    let call = |row: usize, name: &str, named: Option<String>, args: &[bool]| (row, name.to_string(), named, args.to_vec());
    assert_eq!(
        calls,
        [
            call(11, "start", clock(), &[false, true]),
            call(12, "name", timer(), &[]),
            call(14, "start", clock(), &[]),
            call(15, "name", timer(), &[]),
            call(16, "make", timer(), &[]),
            call(17, "make", timer(), &[]),
            call(18, "make", timer(), &[]),
            call(19, "make", timer(), &[]),
        ]
    );
    // `$this` is no local: no read of a variable `this`, and its value is
    // the method's class, in a closure of the method too
    // a reference that reads the method's receiver, declaring nothing
    let reads: Vec<_> = fa.refs().iter().filter(|r| r.target_name == "this").collect();
    assert!(!reads.is_empty());
    assert!(reads.iter().all(|r| r.receiver_method().is_some() && r.resolved_symbol().is_none()), "{reads:?}");
    assert!(fa.symbols().iter().all(|s| s.name != "this" && s.name != "$this"));
    let this = |needle: &str| {
        let start = at(CALLS, needle, 0);
        let span = crate::model::file_analysis::Span { start, end: tree_sitter::Point { column: start.column + 5, ..start } };
        fa.expr_type_at_span(span, None)
    };
    let timer = Some(crate::model::file_analysis::InferredType::ClassName("App\\Timer".into()));
    assert_eq!(this("$this->made"), timer);
    assert_eq!(this("$this->name;"), timer);
}

/// Goto-def from a member's name at a call site lands on its declaration,
/// whatever typed the receiver: a parameter, a nullable parameter, a
/// promoted property, `$this`, or a class named by `self`, `static` or its
/// spelling. A property read lands on the property, never on the method
/// that shares its name.
#[cfg(feature = "php")]
#[test]
fn a_member_at_a_call_site_resolves_to_its_declaration() {
    let ws = Workspace::new(&[("/fake/php/App/Timer.php", CALLS)]);
    let def = |needle: &str, offset: usize| ws.defs("Timer.php", needle, offset);
    let decl = |row: usize, column: usize| vec![site("Timer.php", row, column)];
    assert_eq!(def("start(1", 0), decl(3, 30), "a parameter's declared class");
    assert_eq!(def("name();\n        $t?", 0), decl(8, 20), "nullsafe call");
    assert_eq!(def("name;\n        $this->made", 0), decl(9, 19), "nullsafe read: the property");
    assert_eq!(def("made->start", 0), decl(6, 47), "a promoted property");
    assert_eq!(def("start();\n        $this->name", 0), decl(3, 30), "through a promoted property's type");
    assert_eq!(def("name();\n        self", 0), decl(8, 20), "`$this`");
    assert_eq!(def("make();\n        static", 0), decl(7, 27), "`self::`");
    assert_eq!(def("make();\n        Timer", 0), decl(7, 27), "`static::`");
    assert_eq!(def("make();\n        \\", 0), decl(7, 27), "a class named by its spelling");
    assert_eq!(def("make();\n        return", 0), decl(7, 27), "a qualified spelling");
    assert_eq!(def("name;\n    }", 0), decl(9, 19), "`$this` in a closure of the method");
}

/// A method and a property of one name are separate members: a rename of
/// either rewrites its declaration and its own uses alone, from the
/// declaration or from a use. A class named by a static call is a class
/// reference.
#[cfg(feature = "php")]
#[test]
fn a_member_renames_with_its_call_sites_and_keeps_to_its_family() {
    let ws = Workspace::new(&[("/fake/php/App/Timer.php", CALLS)]);
    let rows = |sites: Sites| sites.into_iter().map(|(_, r, c)| (r, c)).collect::<Vec<_>>();
    let method = [(8, 20), (12, 13), (15, 15)];
    assert_eq!(rows(ws.renames("Timer.php", "name() {}", 0)), method, "from the declaration");
    assert_eq!(rows(ws.renames("Timer.php", "name();\n        self", 0)), method, "from a call site");
    let property = [(9, 19), (13, 13), (20, 30)];
    assert_eq!(rows(ws.renames("Timer.php", "name;\n    public function run", 0)), property);
    assert_eq!(rows(ws.renames("Timer.php", "name;\n    }", 0)), property);
    let make = [(7, 27), (16, 14), (17, 16), (18, 15), (19, 20)];
    assert_eq!(rows(ws.renames("Timer.php", "make();\n        Timer", 0)), make);
    // the class token of a static call renames with the class
    assert!(rows(ws.renames("Timer.php", "Timer {", 0)).contains(&(18, 8)));
}

const BASE: &str = "<?php
namespace Lib;

class Base {
    public string $label;
    public function greet() {}
    public static function make() {}
}
";

const CHILD: &str = "<?php
namespace App;

use Lib\\Base;

class Child extends Base {
    public function run(Child $c, ?Base $b) {
        $c->greet();
        $this->greet();
        $b?->greet();
        $c->label;
        self::make();
        Base::make();
    }
}
";

/// A member inherited from a class in another file resolves up the
/// `extends` chain, and renames across both files from either side.
#[cfg(feature = "php")]
#[test]
fn an_inherited_member_resolves_and_renames_across_files() {
    let ws = Workspace::new(&[("/fake/php/Lib/Base.php", BASE), ("/fake/php/App/Child.php", CHILD)]);
    let greet = vec![site("Base.php", 5, 20)];
    assert_eq!(ws.defs("Child.php", "greet();\n        $this", 0), greet, "a parameter typed by the child");
    assert_eq!(ws.defs("Child.php", "greet();\n        $b", 0), greet, "`$this`");
    assert_eq!(ws.defs("Child.php", "greet();\n        $c->label", 0), greet, "a nullsafe call");
    assert_eq!(ws.defs("Child.php", "label", 0), vec![site("Base.php", 4, 19)], "an inherited property");
    let make = vec![site("Base.php", 6, 27)];
    assert_eq!(ws.defs("Child.php", "make();\n        Base", 0), make, "`self::` up the chain");
    assert_eq!(ws.defs("Child.php", "make();\n    }", 0), make, "a class named through the use-map");

    let greets = vec![site("Base.php", 5, 20), site("Child.php", 7, 12), site("Child.php", 8, 15), site("Child.php", 9, 13)];
    assert_eq!(ws.renames("Base.php", "greet", 0), greets, "from the declaration");
    assert_eq!(ws.renames("Child.php", "greet();\n        $this", 0), greets, "from a call site");
    assert_eq!(ws.renames("Child.php", "label", 0), vec![site("Base.php", 4, 19), site("Child.php", 10, 12)]);
}

/// Hover on a member at a call site shows the declaration it resolves to.
#[cfg(feature = "php")]
#[test]
fn a_member_call_hovers_as_its_declaration() {
    let fa = php(CALLS);
    let hover = fa.hover_info(at(CALLS, "start(1", 0), CALLS, None).unwrap_or_default();
    assert!(hover.contains("public function start()"), "{hover}");
}

const HELPERS: &str = "<?php
namespace Lib;

function helper(...$xs) {}
";

/// A free call is an `Invoke` of the function its name names, by identity,
/// and its ref is pinned to that function's namespace: a bare name is the
/// namespace in force's own function when the file declares one, else that
/// function falling back to the global one, and pins neither; a qualified
/// name resolves like a class spelling.
#[cfg(feature = "php")]
#[test]
fn a_free_call_is_an_invoke_of_its_function() {
    use crate::model::file_analysis::RefKind;
    let src = "<?php
namespace App;

function local() {}
local(1, ...$xs);
\\Lib\\helper(2);
Sub\\helper();
strlen('x');
";
    let fa = php(src);
    assert_eq!(
        call_invokes(&fa),
        [
            ("App\\local".to_string(), None, true, Some(vec![false, true])),
            ("Lib\\helper".to_string(), None, false, Some(vec![false])),
            ("App\\Sub\\helper".to_string(), None, false, Some(vec![])),
            ("App\\strlen".to_string(), Some("strlen".to_string()), false, Some(vec![false])),
        ]
    );
    let pins: Vec<(&str, Option<&str>)> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::FunctionCall))
        .map(|r| (r.target_name.as_str(), r.resolved_package()))
        .collect();
    assert_eq!(
        pins,
        [("local", Some("App")), ("\\Lib\\helper", Some("Lib")), ("Sub\\helper", Some("App\\Sub")), ("strlen", None)]
    );

    let ws = Workspace::new(&[("/fake/php/Lib/helpers.php", HELPERS), ("/fake/php/App/main.php", src)]);
    assert_eq!(ws.defs("main.php", "helper(2)", 0), vec![site("helpers.php", 3, 9)]);
    assert_eq!(ws.defs("main.php", "local(1", 0), vec![site("main.php", 3, 9)]);
}

/// (callee, its fallback, defined in this file, which arguments spread) of
/// each free call.
fn call_invokes(fa: &FileAnalysis) -> Vec<(String, Option<String>, bool, Option<Vec<bool>>)> {
    use crate::model::witnesses::{CallArg, Callee, WitnessPayload};
    fa.witnesses
        .all()
        .iter()
        .filter_map(|w| match &w.payload {
            WitnessPayload::Invoke { callee: Callee::Function { name, local, fallback, .. }, args, .. } => Some((
                name.clone(),
                fallback.as_deref().map(str::to_string),
                local.is_some(),
                args.as_ref().map(|a| a.iter().map(|a| matches!(a, CallArg::Unpack { .. })).collect()),
            )),
            _ => None,
        })
        .collect()
}

/// A promoted property read in another file renames the property, the
/// constructor's local and its body uses as one.
#[cfg(feature = "php")]
#[test]
fn a_promoted_property_renames_from_a_read_in_another_file() {
    let user = "<?php\nfunction age(Order $o) { return $o->made; }\n";
    let ws = Workspace::new(&[("/fake/php/Order.php", PROMOTED), ("/fake/php/user.php", user)]);
    assert_eq!(
        ws.renames("user.php", "made", 0),
        [site("Order.php", 2, 47), site("Order.php", 2, 56), site("Order.php", 3, 42), site("user.php", 1, 36)]
    );
}

const RETURNS: &str = "<?php
namespace App;

use Lib\\Clock;

class Builder {
    public function with(): static { return $this; }
    public function again(): self { return $this; }
    public function maybe(): ?Builder {}
    public function nullable(): ?static {}
    public function clock(): Clock {}
    public function full(): \\Lib\\Clock {}
    public function either(): Clock|int {}
    public function nothing(): void {}
    public function count(): int {}
    public function bare() {}
    public function run() {
        $this->with()->again()->maybe()->nullable()->clock()->tick();
    }
}

function make(): Builder {}
make()->full()->tick();
";

const CLOCK: &str = "<?php
namespace Lib;

class Clock {
    public function tick(): int {}
}
";

/// A declared return is the callable's value: a class spelling resolves
/// through the use-map, `self` and `static` name the class the method is
/// written in, a nullable class is the class or null, a union is the join
/// of its arms, and `void` or no declaration states no type.
#[cfg(feature = "php")]
#[test]
fn a_declared_return_is_the_callables_value() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php(RETURNS);
    let ret = |m: &str| fa.find_method_return_type("App\\Builder", m, None, None);
    let builder = Some(T::ClassName("App\\Builder".into()));
    let clock = Some(T::ClassName("Lib\\Clock".into()));
    assert_eq!(ret("with"), builder, "`static`");
    assert_eq!(ret("again"), builder, "`self`");
    let or = |a: T, b: T| crate::model::file_analysis::join_all(&[a, b], &crate::model::file_analysis::Unordered);
    assert_eq!(ret("maybe"), or(T::ClassName("App\\Builder".into()), T::Undef), "a nullable class");
    assert_eq!(ret("nullable"), or(T::ClassName("App\\Builder".into()), T::Undef), "a nullable `static`");
    assert_eq!(ret("clock"), clock, "an imported class");
    assert_eq!(ret("full"), clock, "a fully qualified class");
    assert_eq!(ret("count"), Some(T::Numeric));
    assert_eq!(ret("either"), or(T::ClassName("Lib\\Clock".into()), T::Numeric), "a union is the join of its arms");
    let union = php("<?php\nclass A {\n    public function orNull(): self|null {}\n    public function either(): self|int {}\n}\n");
    let a = or(T::ClassName("A".into()), T::Undef);
    assert_eq!(union.find_method_return_type("A", "orNull", None, None), a, "`self|null` reads as `?self`");
    assert_eq!(union.find_method_return_type("A", "either", None, None), or(T::Numeric, T::ClassName("A".into())), "a union of `self` with another type");
    assert_eq!(ret("nothing"), None);
    assert_eq!(ret("bare"), None);
    assert_eq!(fa.sub_return_type_at_arity("make", Some(0)), builder, "a function's declared return");
}

/// `self` and `static` name the class they are written in wherever a type
/// is written: a parameter, a property, a promoted parameter, a closure's
/// parameter, nullable or not.
#[cfg(feature = "php")]
#[test]
fn self_names_the_enclosing_class_in_every_written_type() {
    use crate::model::file_analysis::RefKind;
    let fa = php("<?php
namespace App;

class Node {
    private ?self $next;
    public function __construct(private self $peer) {}
    public function link(self $other) {
        $other->hop();
        $this->next->hop();
        $this->peer->hop();
        $f = function (?self $n) { $n->hop(); };
    }
    public function hop() {}
}
");
    let receivers: Vec<Option<String>> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "hop")
        .map(|r| fa.receiver_classes(r, None, crate::model::file_analysis::ReceiverPolicy::Navigate).single().map(str::to_string))
        .collect();
    let node = || Some("App\\Node".to_string());
    assert_eq!(receivers, [node(), node(), node(), node()]);
}

/// `self` and `parent` name a class only inside a class body: a method's
/// return, parameter and caught exception name the class around it (or
/// the one it extends), through a nested closure too, while a free
/// function's name none, whatever namespace holds it.
#[cfg(feature = "php")]
#[test]
fn self_and_parent_name_no_class_outside_a_class_body() {
    use crate::model::file_analysis::{InferredType as T, RefKind};
    let fa = php("<?php
namespace App;

class Base { public function hop() {} }
class Node extends Base {
    public function me(): self {}
    public function up(): parent {}
    public function link(self $other, parent $up) {
        try {} catch (self $e) { $e->hop(); }
        $other->hop();
        $up->hop();
        $f = function (self $n) { $n->hop(); };
    }
}
function made(): self {}
function loose(self $x, parent $y) {
    try {} catch (self $e) { $e->hop(); }
    $x->hop();
    $y->hop();
}
");
    let ret = |m: &str| fa.find_method_return_type("App\\Node", m, None, None);
    assert_eq!(ret("me"), Some(T::ClassName("App\\Node".into())));
    assert_eq!(ret("up"), Some(T::ClassName("App\\Base".into())));
    assert_eq!(fa.sub_return_type_at_arity("made", Some(0)), None, "a free function's `self`");
    let receivers: Vec<(usize, Option<String>)> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "hop")
        .map(|r| {
            let class = fa.receiver_classes(r, None, crate::model::file_analysis::ReceiverPolicy::Navigate);
            (r.span.start.row, class.single().map(str::to_string))
        })
        .collect();
    let class = |c: &str| Some(c.to_string());
    assert_eq!(
        receivers,
        [
            (8, class("App\\Node")),
            (9, class("App\\Node")),
            (10, class("App\\Base")),
            (11, class("App\\Node")),
            (16, None),
            (17, None),
            (18, None),
        ]
    );
}

/// A call's value is its callee's declared return, so a chain of calls
/// types hop by hop: every receiver in `$this->with()->again()->…->tick()`
/// is the class the previous call returns, and a free call's value starts
/// a chain too.
#[cfg(feature = "php")]
#[test]
fn a_call_chain_types_through_declared_returns() {
    use crate::model::file_analysis::RefKind;
    let fa = php(RETURNS);
    let receivers: Vec<(&str, Option<String>)> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::MethodCall { .. }))
        .map(|r| (r.target_name.as_str(), fa.receiver_classes(r, None, crate::model::file_analysis::ReceiverPolicy::Navigate).single().map(str::to_string)))
        .collect();
    let builder = || Some("App\\Builder".to_string());
    let clock = || Some("Lib\\Clock".to_string());
    assert_eq!(
        receivers,
        [
            ("with", builder()),
            ("again", builder()),
            ("maybe", builder()),
            ("nullable", builder()),
            ("clock", builder()),
            ("tick", clock()),
            ("full", builder()),
            ("tick", clock()),
        ]
    );
}

/// From a chained receiver, goto-def and rename reach the member of the
/// class the previous call returns, in another file too, and hover on a
/// call shows the return it resolves to.
#[cfg(feature = "php")]
#[test]
fn a_chained_member_resolves_across_files_and_hovers_its_return() {
    let ws = Workspace::new(&[("/fake/php/Lib/Clock.php", CLOCK), ("/fake/php/App/Builder.php", RETURNS)]);
    let tick = vec![site("Clock.php", 4, 20)];
    assert_eq!(ws.defs("Builder.php", "tick();\n    }", 0), tick, "a method chain");
    assert_eq!(ws.defs("Builder.php", "full()->tick", 8), tick, "a chain from a free call");
    assert_eq!(ws.defs("Builder.php", "clock()->tick", 0), vec![site("Builder.php", 10, 20)]);
    assert_eq!(
        ws.renames("Clock.php", "tick", 0),
        [site("Builder.php", 17, 62), site("Builder.php", 22, 16), site("Clock.php", 4, 20)]
    );

    let fa = php(RETURNS);
    let hover = fa.hover_info(at(RETURNS, "clock()->tick", 0), RETURNS, None).unwrap_or_default();
    assert!(hover.contains("*returns: Lib\\Clock*"), "{hover}");
    let hover = fa.hover_info(at(RETURNS, "with()->again", 0), RETURNS, None).unwrap_or_default();
    assert!(hover.contains("*returns: App\\Builder, the receiver's class (`Self`)*"), "{hover}");
}

/// Hover on a typed call into another file shows the method's declaration
/// and the file it lives in, never `name: Type` as if it were a field; a
/// property shows its type, and both read in PHP's words (`bool`, not the
/// engine's `Bool`).
#[cfg(feature = "php")]
#[test]
fn a_cross_file_member_call_hovers_as_its_declaration_in_php_words() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let handler = "<?php\nnamespace Lib;\n\nclass Handler {\n    public bool $on;\n    public function isHandling(int $level): bool {}\n}\n";
    let runner = "<?php\nnamespace App;\n\nuse Lib\\Handler;\n\nclass Runner {\n    public function run(Handler $h) {\n        $h->isHandling(1);\n        return $h->on;\n    }\n}\n";
    let root = std::env::temp_dir().join(format!("php-hover-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    for (name, src) in [("Handler.php", handler), ("Runner.php", runner)] {
        std::fs::write(root.join(name), src).unwrap();
        idx.insert_workspace_for_test(root.join(name), php(src));
    }
    let path = root.join("Runner.php");
    let file = idx.workspace_file_for_test(&path).unwrap();
    let docs = OpenDocs::new();
    let hover = |needle: &str| {
        let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(path.clone()));
        let cs = resolve(&docs, &file, key, at(runner, needle, 0), Some(&idx), OverrideScope::default()).with_source(runner);
        crate::lsp::symbols::pack_hover_markdown(&cs, "php").unwrap_or_default()
    };
    let call = hover("isHandling(1)");
    let field = hover("on;");
    std::fs::remove_dir_all(&root).ok();
    assert!(call.contains("public function isHandling(int $level): bool"), "{call}");
    assert!(call.contains("Handler.php"), "{call}");
    assert!(!call.contains("*member*") && !call.contains("Bool"), "{call}");
    assert!(field.contains("on: bool"), "{field}");
}

const FLUENT_BASE: &str = "<?php
namespace Lib;

class Query {
    public function where(): static {}
    public function first(): Row {}
}

class Row {
    public function id(): int {}
}
";

const FLUENT_CHILD: &str = "<?php
namespace App;

use Lib\\Query;

class Users extends Query {
    public function active(): static {}
    public function run(Users $q) {
        $q->active()->where()->first()->id();
        $this->where()->first();
    }
}
";

/// An inherited method's declared return types a chain off the child, and
/// a `static` return names the class the call is made on: `where()`
/// declared on `Query` and called on a `Users` answers `Users`.
#[cfg(feature = "php")]
#[test]
fn an_inherited_declared_return_types_the_chain_across_files() {
    use crate::model::file_analysis::RefKind;
    let ws = Workspace::new(&[("/fake/php/Lib/Query.php", FLUENT_BASE), ("/fake/php/App/Users.php", FLUENT_CHILD)]);
    assert_eq!(ws.defs("Users.php", "where()->first()->id", 0), vec![site("Query.php", 4, 20)]);
    assert_eq!(ws.defs("Users.php", "first()->id", 0), vec![site("Query.php", 5, 20)]);
    assert_eq!(ws.defs("Users.php", "id()", 0), vec![site("Query.php", 9, 20)]);
    assert_eq!(ws.defs("Users.php", "first();", 0), vec![site("Query.php", 5, 20)]);

    let child = ws.idx.workspace_file_for_test(std::path::Path::new("/fake/php/App/Users.php")).unwrap();
    let receivers: Vec<(&str, Option<String>)> = child
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::MethodCall { .. }))
        .map(|r| (r.target_name.as_str(), child.receiver_classes(r, Some(&ws.idx), crate::model::file_analysis::ReceiverPolicy::Navigate).single().map(str::to_string)))
        .collect();
    let s = |c: &str| Some(c.to_string());
    assert_eq!(
        receivers,
        [
            ("active", s("App\\Users")),
            ("where", s("App\\Users")),
            ("first", s("App\\Users")),
            ("id", s("Lib\\Row")),
            ("where", s("App\\Users")),
            ("first", s("App\\Users")),
        ]
    );
    // a call resolved in another file hovers with that file's declared
    // return, once the file is enriched as an open document is
    let mut open = (*child).clone();
    open.enrich_imported_types_with_keys(Some(&ws.idx));
    let hover = |needle: &str| open.hover_info(at(FLUENT_CHILD, needle, 0), FLUENT_CHILD, Some(&ws.idx)).unwrap_or_default();
    assert!(hover("where()->first();").contains("*returns: App\\Users, the receiver's class (`Self`)*"), "{}", hover("where()->first();"));
    assert!(hover("first()->id").contains("*returns: Lib\\Row*"), "{}", hover("first()->id"));
}


const VARS: &str = "<?php
namespace App;

use Lib\\Clock;
use Lib\\Timer;

class Box {
    public ?Clock $clock;
    public function clock(): Clock {}
    public function run(Timer $t, array $xs) {
        $b = $this->clock();
        $b->tick();
        if ($t) { $d = $b; }
        $d->tick();
        $b = $t;
        $b->stop();
        foreach ($xs as $k => $v) { $v; }
        $this->clock = $b;
        $f = function () use ($b, &$z) { $e = $b; return $e; };
        $g = fn() => $d;
        $z;
        $e;
        $i = $this->clock()[0];
    }
}
";

const TIMER: &str = "<?php
namespace Lib;

class Timer {
    public function stop() {}
}
";

/// A body that sees no variable around it answers no type for one: a
/// function's `$config` is not the script's, and a method's bare `$peer`
/// is not the property a promoted parameter declares.
#[cfg(feature = "php")]
#[test]
fn a_closed_body_types_no_variable_of_the_code_around_it() {
    use crate::model::file_analysis::InferredType as T;
    let src = "<?php
namespace App;

class Clock { public function tick() {} }
function clock(): Clock {}

$config = clock();
function f() { return $config; }
class Box {
    public function __construct(private Clock $peer) {}
    public function m() { return $peer; }
}
";
    let fa = php(src);
    let clock = Some(T::ClassName("App\\Clock".into()));
    assert_eq!(fa.inferred_type_via_bag("config", at(src, "; }", 0)), None);
    assert_eq!(fa.inferred_type_via_bag("config", at(src, "\nfunction f", 0)), clock, "the script's own");
    assert_eq!(fa.inferred_type_via_bag("peer", at(src, "; }\n}", 0)), None);
}

/// (name, row, column) of every local `Variable` the analysis declares.
fn locals(fa: &FileAnalysis) -> Vec<(String, usize, usize)> {
    fa.symbols()
        .iter()
        .filter(|s| s.kind == SymKind::Variable)
        .map(|s| (s.name.clone(), s.selection_span.start.row, s.selection_span.start.column))
        .collect()
}

/// A variable is its function's: the first write declares it, a write in
/// a branch is no block of its own, and every later write is a write of
/// that declaration. A closure's own writes are its own, and `use (&$z)`
/// declares `$z` in the function around the closure.
#[cfg(feature = "php")]
#[test]
fn a_write_declares_its_variable_once_per_function() {
    let fa = php(VARS);
    let mut got = locals(&fa);
    got.sort();
    let want: Vec<(String, usize, usize)> = [
        ("b", 10, 9),
        ("d", 12, 19),
        ("e", 18, 42),
        ("f", 18, 9),
        ("g", 19, 9),
        ("i", 22, 9),
        ("k", 16, 25),
        ("t", 9, 31),
        ("v", 16, 31),
        ("xs", 9, 41),
        ("z", 18, 36),
    ]
    .iter()
    .map(|(n, r, c)| (n.to_string(), *r, *c))
    .collect();
    assert_eq!(got, want);
    let scope_of = |n: &str| fa.symbols().iter().find(|s| s.kind == SymKind::Variable && s.name == n).unwrap().scope;
    assert_eq!(scope_of("d"), scope_of("b"), "a branch is no scope of its own");
    assert_eq!(scope_of("z"), scope_of("b"), "a by-reference capture declares around the closure");
    assert_ne!(scope_of("e"), scope_of("b"), "a closure's write is the closure's");
}

/// A by-name ask agrees with the binding a read carries: a read above the
/// write that declares its variable (a loop's) binds to that declaration,
/// and `resolve_variable` there names it too.
#[cfg(feature = "php")]
#[test]
fn a_by_name_ask_names_the_declaration_the_read_binds() {
    let src = "<?php\nfunction f($xs) {\n    foreach ($xs as $v) {\n        if ($acc) { $acc->add($v); }\n        $acc = $v;\n    }\n}\n";
    let fa = php(src);
    let read = Point::new(3, 13);
    let bound = fa.ref_at(read).and_then(|r| r.resolved_symbol()).expect("the read binds");
    assert_eq!(fa.symbol(bound).selection_span.start, Point::new(4, 9), "to the declaring write");
    assert_eq!(fa.resolve_variable("acc", read).map(|s| s.id), Some(bound));
}

/// A caught exception is an instance of the one class its clause names; a
/// clause naming several states no single type.
#[cfg(feature = "php")]
#[test]
fn a_caught_exception_is_its_clauses_class() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php("<?php\nfunction f() {\n    try {} catch (Oops $e) { $e; }\n    try {} catch (A | B $u) { $u; }\n}\n");
    assert_eq!(fa.inferred_type_via_bag("e", Point::new(2, 30)), Some(T::ClassName("Oops".into())));
    assert_eq!(fa.inferred_type_via_bag("u", Point::new(3, 31)), None);
}

/// A variable's value is what was last written to it: an assignment edges
/// to its right-hand side, so a declared return flows through it, a write
/// replaces what came before, and a value inside the right-hand side (a
/// subscripted call) is not the variable's.
#[cfg(feature = "php")]
#[test]
fn a_variables_value_flows_from_its_last_write() {
    use crate::model::file_analysis::{InferredType as T, Span};
    let fa = php(VARS);
    let recv = |needle: &str| {
        let start = at(VARS, needle, 0);
        let end = tree_sitter::Point { column: start.column + 2, ..start };
        fa.expr_type_at_span(Span { start, end }, None)
    };
    let clock = Some(T::ClassName("Lib\\Clock".into()));
    assert_eq!(recv("$b->tick"), clock, "a declared return");
    assert_eq!(recv("$d->tick"), clock, "through another variable");
    assert_eq!(recv("$b->stop"), Some(T::ClassName("Lib\\Timer".into())), "the later write replaces the earlier");
    assert_eq!(fa.inferred_type_via_bag("i", at(VARS, "    }\n}", 0)), Some(InferredType::Unknown), "a subscripted call is not its value");
    // the closure reads the captured variable's value where it is written
    assert_eq!(fa.inferred_type_via_bag("e", at(VARS, "return $e", 7)), Some(T::ClassName("Lib\\Timer".into())));
}

/// Every use of a variable in its function is a reference to its one
/// declaration: rename rewrites the declaration, the later writes, the
/// reads above and below them, a closure's capture and its body's use, and
/// an arrow function's read. A closure's own variable stays the closure's.
#[cfg(feature = "php")]
#[test]
fn a_local_renames_with_every_write_and_read_in_its_function() {
    let at = |needle: &str| at(VARS, needle, 1);
    let renames = |p: tree_sitter::Point| renames(VARS, p.row, p.column);
    let sites = |rows: &[(usize, usize)]| rows.iter().map(|&(r, c)| (r, c, c + 1)).collect::<Vec<_>>();
    let b = sites(&[(10, 9), (11, 9), (12, 24), (14, 9), (15, 9), (17, 24), (18, 31), (18, 47)]);
    assert_eq!(renames(at("$b = $t")), b, "from a later write");
    assert_eq!(renames(at("$b; return")), b, "from the closure's use");
    assert_eq!(renames(at("$b, &")), b, "from the capture");
    assert_eq!(renames(at("$d->tick")), sites(&[(12, 19), (13, 9), (19, 22)]), "an arrow function sees the function's");
    assert_eq!(renames(at("$e = $b")), sites(&[(18, 42), (18, 58)]), "the closure's own");
    assert_eq!(renames(at("$z;")), sites(&[(18, 36), (20, 9)]), "declared by the by-reference capture");
    let ws = Workspace::new(&[("/fake/php/App/Box.php", VARS)]);
    assert_eq!(ws.defs("Box.php", "$b->stop", 1), vec![site("Box.php", 10, 9)]);
    assert_eq!(ws.defs("Box.php", "$e;\n        $i", 1), vec![], "no variable of the closure's");
}

/// Highlight tells a write from a read, and `$this->p = v` writes the
/// property.
#[cfg(feature = "php")]
#[test]
fn a_write_highlights_as_a_write() {
    use crate::model::file_analysis::{AccessKind, RefKind};
    let ws = Workspace::new(&[("/fake/php/App/Box.php", VARS)]);
    let mut kinds: Vec<(usize, usize, AccessKind)> = ws.ask("Box.php", "$b->stop", 1, |cs| {
        cs.highlights().into_iter().map(|l| (l.span.start.row, l.span.start.column, l.access)).collect()
    });
    kinds.sort_by_key(|&(r, c, _)| (r, c));
    assert_eq!(kinds[0], (10, 9, AccessKind::Declaration));
    assert_eq!(kinds[3], (14, 9, AccessKind::Write));
    assert!(kinds.iter().filter(|k| k.2 == AccessKind::Read).count() == kinds.len() - 2, "{kinds:?}");
    let fa = php(VARS);
    let clock: Vec<(usize, AccessKind)> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::FieldAccess { .. }) && r.target_name == "clock")
        .map(|r| (r.span.start.row, r.access))
        .collect();
    assert_eq!(clock, [(17, AccessKind::Write)]);
}

/// An assignment writes the place its left side denotes: `$this->p = v`
/// gives the property `v`'s value and writes its token, and a compound
/// write writes it too.
#[cfg(feature = "php")]
#[test]
fn an_assignment_writes_the_member_its_left_side_reads() {
    use crate::model::file_analysis::{AccessKind, RefKind};
    let fa = php("<?php
namespace App;

class Clock { public function tick() {} }
function clock(): Clock {}

class Box {
    public $c;
    public $n;
    public function fill() {
        $this->c = clock();
        $this->n += 1;
        $this->c->tick();
    }
}
");
    let access = |name: &str| -> Vec<(usize, AccessKind)> {
        fa.refs()
            .iter()
            .filter(|r| matches!(r.kind, RefKind::FieldAccess { .. }) && r.target_name == name)
            .map(|r| (r.span.start.row, r.access))
            .collect()
    };
    assert_eq!(access("c"), [(10, AccessKind::Write), (12, AccessKind::Read)]);
    assert_eq!(access("n"), [(11, AccessKind::Write)]);
    let tick = fa.refs().iter().find(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "tick").unwrap();
    // `$c` is public and declares no type, so another file may store
    // anything there; the write in sight is the class it is known to hold.
    assert_eq!(fa.receiver_classes(tick, None, crate::model::file_analysis::ReceiverPolicy::Navigate).hoped(), Some("App\\Clock"));
}

/// A function sees no variable of the file around it: the script's
/// `$config` and the function's are two variables.
#[cfg(feature = "php")]
#[test]
fn a_function_sees_no_variable_of_the_code_around_it() {
    let src = "<?php\n$config = 1;\nfunction f() { $config = 2; return $config; }\n$config;\n";
    let fa = php(src);
    assert_eq!(locals(&fa), [("config".to_string(), 1, 1), ("config".to_string(), 2, 16)]);
    let bound = |row: usize| {
        let r = fa.refs().iter().find(|r| r.span.start.row == row && r.target_name == "config").unwrap();
        fa.symbol(r.resolved_symbol().unwrap()).selection_span.start.row
    };
    assert_eq!(bound(2), 2);
    assert_eq!(bound(3), 1);
}

/// A variable's call dispatches on the value written to it, in another
/// file too.
#[cfg(feature = "php")]
#[test]
fn a_call_on_a_variable_resolves_across_files() {
    let ws = Workspace::new(&[
        ("/fake/php/App/Box.php", VARS),
        ("/fake/php/Lib/Clock.php", CLOCK),
        ("/fake/php/Lib/Timer.php", TIMER),
    ]);
    assert_eq!(ws.defs("Box.php", "tick();\n        if", 0), vec![site("Clock.php", 4, 20)]);
    assert_eq!(ws.defs("Box.php", "tick();\n        $b", 0), vec![site("Clock.php", 4, 20)]);
    assert_eq!(ws.defs("Box.php", "stop()", 0), vec![site("Timer.php", 4, 20)]);
}

const NEW: &str = "<?php
namespace App;

use Lib\\Clock;

class Base {
    public function __construct(int $n) {}
}
class Box extends Base {
    public function __construct(Clock $c) {}
    public function make(Clock $k) {
        $a = new Clock(1);
        $b = new \\Lib\\Clock;
        $c = new self(new Clock());
        $d = new static($k);
        $e = new parent(2);
        $cls = Clock::class;
        $f = new $cls();
        $g = $cls::tick();
        $h = new class($a) extends Base {
            public function hi() { return $this; }
        };
        $h->hi();
        $i = self::class;
    }
}
";

/// A construction's value is an instance of the class it names, through
/// the use-map: `self` is the class the method is written in, and so is
/// `static` where no call says which class it is made on,
/// `parent` the one it extends, `new $cls` the class the variable holds,
/// and an anonymous class is its own class. A class literal is its class.
#[cfg(feature = "php")]
#[test]
fn a_construction_is_an_instance_of_its_class() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php(NEW);
    let end = at(NEW, "    }\n}", 0);
    let class = |c: &str| Some(T::ClassName(c.into()));
    let just = |c: &str| Some(T::ClassName(ObjectOf::exactly(c)));
    let ty = |v: &str| fa.inferred_type_via_bag(v, end);
    assert_eq!(ty("a"), just("Lib\\Clock"));
    assert_eq!(ty("b"), just("Lib\\Clock"), "fully qualified, without an argument list");
    assert_eq!(ty("c"), just("App\\Box"));
    assert_eq!(ty("d"), class("App\\Box"), "`static` asked with no call site");
    assert_eq!(ty("e"), just("App\\Base"));
    assert_eq!(ty("cls"), just("Lib\\Clock"), "a class literal");
    assert_eq!(ty("f"), just("Lib\\Clock"), "the class a variable holds");
    assert_eq!(ty("h"), just("App\\class@anonymous:20:18"));
    assert_eq!(ty("i"), just("App\\Box"));
}

const PARENT: &str = "<?php
namespace App;
interface Shape {}
trait Named { public function name(): string { return ''; } }
class Base {
    public function base(): self { return $this; }
}
class Kid extends Base implements Shape {
    use Named;
    public parent $p;
    public function own(parent $q): ?parent {
        $a = parent::base();
        $b = parent::class;
        $c = new parent();
        $d = $q;
        $e = $this->p;
        return $a;
    }
}
class Lone implements Shape {
    public function f(): parent {
        $x = new parent();
        $y = parent::class;
        $z = new $u();
    }
}
";

/// `parent` names the class the writing class extends, wherever it is
/// written: a call's receiver, a class literal, a construction, and a
/// written type. A class that extends nothing has no `parent`, whatever
/// it implements or uses.
#[cfg(feature = "php")]
#[test]
fn parent_names_the_class_extended() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php(PARENT);
    let base = Some(T::ClassName("App\\Base".into()));
    let just_base = Some(T::ClassName(ObjectOf::exactly("App\\Base")));
    let kid_end = at(PARENT, "        return $a;", 0);
    let ty = |v: &str, at| fa.inferred_type_via_bag(v, at);
    assert_eq!(ty("a", kid_end), base, "`parent::m()` dispatches on the extended class");
    assert_eq!(ty("b", kid_end), just_base, "`parent::class`");
    assert_eq!(ty("c", kid_end), just_base, "`new parent`");
    assert_eq!(ty("d", kid_end), base, "a parameter typed `parent`");
    assert_eq!(ty("e", kid_end), base, "a property typed `parent`");
    let ret = |class: &str, m: &str| fa.find_method_return_type(class, m, None, None);
    let base_or_null =
        crate::model::file_analysis::join_all(&[T::ClassName("App\\Base".into()), T::Undef], &crate::model::file_analysis::Unordered);
    assert_eq!(ret("App\\Kid", "own"), base_or_null, "a nullable `parent` return");
    // an interface or a trait is never what `parent` names
    let lone_end = at(PARENT, "        $z = new $u();", 0);
    assert_eq!(ty("x", lone_end), None);
    assert_eq!(ty("y", lone_end), None);
    // a construction whose class nothing types answers nothing, and its
    // ref on the class token is not its own receiver
    assert_eq!(ty("z", at(PARENT, "$z = new $u();\n", 15)), None);
    assert_eq!(ret("App\\Lone", "f"), None);
}

/// A construction is an `Invoke` of the constructor on the class its
/// receiver's value is, with its arguments, and a reference on its class
/// token keyed by that class, never by a constructor name.
#[cfg(feature = "php")]
#[test]
fn a_construction_calls_its_classs_constructor() {
    use crate::model::witnesses::{Callee, Lookup, WitnessPayload};
    let fa = php(NEW);
    let calls: Vec<(String, usize)> = fa
        .witnesses
        .all()
        .iter()
        .filter_map(|w| match &w.payload {
            WitnessPayload::Invoke { callee: Callee::Construct { lookup }, receiver, args, .. } => {
                // the class is the receiver's value, the one store of it
                assert_eq!(*lookup, Lookup::Receiver);
                let on = match receiver {
                    Some(crate::model::witnesses::WitnessAttachment::Expr(recv)) => fa
                        .expr_type_at_span(*recv, None)
                        .and_then(|t| t.class_name().map(str::to_string))
                        .unwrap_or_else(|| "untyped".to_string()),
                    _ => "untyped".to_string(),
                };
                Some((on, args.as_ref().map_or(0, Vec::len)))
            }
            _ => None,
        })
        .collect();
    let want: Vec<(String, usize)> = [
        ("Lib\\Clock", 1),
        ("Lib\\Clock", 0),
        ("App\\Box", 1),
        ("Lib\\Clock", 0),
        ("App\\Box", 1),
        ("App\\Base", 1),
        ("Lib\\Clock", 0),
        ("App\\class@anonymous:20:18", 1),
    ]
    .iter()
    .map(|(c, n)| (c.to_string(), *n))
    .collect();
    assert_eq!(calls, want);
    let sites: Vec<(usize, usize, &str)> = fa
        .refs()
        .iter()
        .filter(|r| r.constructs())
        .map(|r| (r.span.start.row, r.span.start.column, r.target_name.as_str()))
        .collect();
    assert_eq!(
        sites,
        [
            (11, 17, "Lib\\Clock"),
            (12, 17, "Lib\\Clock"),
            (13, 17, "App\\Box"),
            (13, 26, "Lib\\Clock"),
            (14, 17, "App\\Box"),
            (15, 17, "App\\Base"),
            // `new $cls`: the class is a value, read when asked.
            (17, 17, crate::model::conventions::CONSTRUCTED_BY_VALUE),
            (19, 17, "App\\class@anonymous:20:18"),
        ]
    );
}

/// The class token of a construction is the class: goto-def and a class
/// rename reach it. The site is a reference to the constructor, which
/// `self`, `static` and `parent` reach, and which rename leaves alone,
/// since no site spells its name.
#[cfg(feature = "php")]
#[test]
fn a_construction_names_its_class_and_reaches_its_constructor() {
    let ws = Workspace::new(&[("/fake/php/App/Box.php", NEW), ("/fake/php/Lib/Clock.php", CLOCK)]);
    let clock = vec![site("Clock.php", 3, 6)];
    assert_eq!(ws.defs("Box.php", "Clock(1)", 0), clock);
    assert_eq!(ws.defs("Box.php", "\\Lib\\Clock;", 5), clock);
    assert_eq!(ws.defs("Box.php", "Clock::class", 0), clock);
    assert_eq!(ws.defs("Box.php", "self(new", 0), vec![site("Box.php", 9, 20)]);
    assert_eq!(ws.defs("Box.php", "parent(2)", 0), vec![site("Box.php", 6, 20)]);
    assert_eq!(ws.defs("Box.php", "tick();", 0), vec![site("Clock.php", 4, 20)], "a class a variable holds");
    let refs = ws.ask("Box.php", "__construct(Clock", 0, |cs| Workspace::sites(cs.references()));
    // The constructor's references are its override family's: `parent`
    // and the anonymous subclass construct `Base`'s.
    let family = [(6, 20), (9, 20), (13, 17), (14, 17), (15, 17), (19, 17)];
    assert_eq!(refs, family.map(|(r, c)| site("Box.php", r, c)));
    assert!(ws.ask("Box.php", "__construct(Clock", 0, |cs| cs.rename_edits("make").is_err()));
    let renamed = ws.renames("Clock.php", "Clock {", 0);
    let in_box: Vec<(usize, usize)> =
        renamed.iter().filter(|(f, ..)| f == "Box.php").map(|&(_, r, c)| (r, c)).collect();
    assert_eq!(in_box, [(3, 8), (9, 32), (10, 25), (11, 17), (12, 22), (13, 26), (16, 15)]);
}

const NEW_BY_VARIABLE: &str = "<?php
namespace App;

use Lib\\Timer;

class Maker {
    public function make() {
        $cls = Timer::class;
        return new $cls(1);
    }
}
";

const NEW_BY_VARIABLE_CLASS: &str = "<?php
namespace Lib;

class Timer {
    public function __construct(int $n) {}
}
";

/// A construction through a variable is keyed by the class the variable
/// holds, so the constructor's references reach it from another file.
#[cfg(feature = "php")]
#[test]
fn a_constructor_reaches_a_construction_through_a_variable_in_another_file() {
    let ws = Workspace::new(&[("/fake/php/App/Maker.php", NEW_BY_VARIABLE), ("/fake/php/Lib/Timer.php", NEW_BY_VARIABLE_CLASS)]);
    let refs = ws.ask("Timer.php", "__construct", 0, |cs| Workspace::sites(cs.references()));
    assert_eq!(refs, vec![site("Maker.php", 8, 19), site("Timer.php", 4, 20)]);
}

const MODEL: &str = "<?php
namespace Lib;

class Model {
    public function __construct(array $a = []) {}
}
";

const MODELS: &str = "<?php
namespace App;

use Lib\\Model;

class User extends Model {}
class Post extends Model {
    public function __construct() {}
}
class Admin extends User {}
";

const MAKES: &str = "<?php
namespace App;

$u = new User();
$p = new Post();
$a = new Admin();
$m = new \\Lib\\Model([]);
";

/// A construction runs the constructor its class declares or inherits,
/// found by its flag, in whichever file declares it: a constructor's
/// references are the constructions of the classes that inherit it, from
/// files that never spell its name, and a class that overrides it
/// constructs through its own.
#[cfg(feature = "php")]
#[test]
fn a_construction_reaches_an_inherited_constructor_across_files() {
    let ws = Workspace::new(&[
        ("/fake/php/Lib/Model.php", MODEL),
        ("/fake/php/App/Models.php", MODELS),
        ("/fake/php/App/Makes.php", MAKES),
    ]);
    // The override family (the default scope) takes in `Post`'s, whose
    // constructions are its own.
    let family = vec![
        site("Makes.php", 3, 9),
        site("Makes.php", 4, 9),
        site("Makes.php", 5, 9),
        site("Makes.php", 6, 9),
        site("Model.php", 4, 20),
        site("Models.php", 7, 20),
    ];
    assert_eq!(ws.ask("Model.php", "__construct", 0, |cs| Workspace::sites(cs.references())), family);
    assert_eq!(ws.ask("Models.php", "__construct", 0, |cs| Workspace::sites(cs.references())), family);
    // Dispatch keeps to the constructions that run it: `User` and `Admin`
    // inherit `Model`'s, `Post` runs its own.
    let dispatch = |file: &str| {
        use crate::index::open_docs::FileKey;
        use crate::index::resolve::{resolve, OverrideScope};
        let (path, src) = ws.files.iter().find(|(p, _)| p.ends_with(file)).unwrap();
        let fa = ws.idx.workspace_file_for_test(path).unwrap();
        let cs = resolve(&ws.store, &fa, FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(path.clone())), at(src, "__construct", 0), Some(&ws.idx), OverrideScope::Dispatch);
        Workspace::sites(cs.references())
    };
    assert_eq!(
        dispatch("Model.php"),
        [site("Makes.php", 3, 9), site("Makes.php", 5, 9), site("Makes.php", 6, 9), site("Model.php", 4, 20)]
    );
    assert_eq!(dispatch("Models.php"), [site("Makes.php", 4, 9), site("Models.php", 7, 20)]);
    // A constructor is retrieved under the classes that may construct
    // through it, from the in-memory class graph.
    let model = ws.idx.workspace_file_for_test(&std::path::PathBuf::from("/fake/php/Lib/Model.php")).unwrap();
    let target = crate::index::resolve::TargetRef::method(
        "__construct".into(),
        "Lib\\Model".into(),
        None,
        &model,
        Some(&ws.idx),
        crate::index::resolve::OverrideScope::Dispatch,
    );
    let mut keys = target.retrieval_keys(model.names());
    keys.sort();
    let mut want: Vec<String> = [
        "__construct",
        "Lib\\Model",
        "App\\User",
        "App\\Post",
        "App\\Admin",
        crate::model::conventions::CONSTRUCTED_BY_VALUE,
    ]
    .iter()
        .map(|n| crate::model::file_analysis::name_match_key(n, model.names()))
        .collect();
    want.sort();
    want.dedup();
    assert_eq!(keys, want);
    // Each construction is keyed by the class its token names, and
    // dispatches on that class when asked.
    let fa = ws.idx.workspace_file_for_test(&std::path::PathBuf::from("/fake/php/App/Makes.php")).unwrap();
    let stamped: Vec<(&str, Option<String>)> = fa
        .refs()
        .iter()
        .filter(|r| r.constructs())
        .map(|r| (r.target_name.as_str(), fa.member_target(r, Some(&ws.idx)).map(|e| e.invocant_class().to_string())))
        .collect();
    assert_eq!(
        stamped,
        [
            ("App\\User", Some("App\\User".to_string())),
            ("App\\Post", Some("App\\Post".to_string())),
            ("App\\Admin", Some("App\\Admin".to_string())),
            ("Lib\\Model", Some("Lib\\Model".to_string())),
        ]
    );
}

/// A class constructs whether or not it declares a constructor, so a
/// construction is never an unresolved method, whatever its class token
/// spells.
#[cfg(feature = "php")]
#[test]
fn a_construction_is_never_an_unresolved_method() {
    // `gone` shows the check runs on this class.
    let src = "<?php\nclass Plain { public function go() {} }\n$p = new Plain();\nPlain::gone();\n";
    assert_eq!(unknown_names(&[], src), ["3: Warning: 'gone' is not defined in Plain"]);
}

/// Every language states its unreadable text the same way, so nothing is
/// reported inside a pack file's error region either: the write to `y` sits
/// in one, the write to `x` beside it does not.
#[cfg(feature = "php")]
#[test]
fn nothing_is_reported_inside_a_pack_files_unreadable_text() {
    let fa = php("<?php\nclass Point { public readonly int $x; public readonly int $y; }\n$p = new Point();\n} $p->x = 1; {\n$p->y = 2;\n");
    assert!(fa.refs().iter().any(|r| r.target_name == "y" && fa.unreadable_at(r.span.start)));
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let messages: Vec<String> = crate::lsp::symbols::collect_diagnostics(&fa, &idx, Default::default())
        .into_iter()
        .map(|d| d.message)
        .collect();
    assert_eq!(messages, ["`x` of Point cannot be set from outside Point or a subclass"]);
}

/// An anonymous class is a class of its own, named by where it is written:
/// its members, its parents and `$this` are its, and its construction
/// dispatches on it.
#[cfg(feature = "php")]
#[test]
fn an_anonymous_class_is_a_class_of_its_own() {
    let fa = php(NEW);
    let anon = "App\\class@anonymous:20:18";
    let sym = fa.symbols().iter().find(|s| s.name == anon).expect("the anonymous class");
    assert_eq!((sym.kind, sym.selection_span.start.row, sym.selection_span.start.column), (SymKind::Class, 19, 17));
    assert!(sym.attributes.iter().any(|a| a == "anonymous"));
    assert_eq!(fa.declared_parents(anon), ["App\\Base"]);
    let hi = fa.symbols().iter().find(|s| s.name == "hi").unwrap();
    assert_eq!(hi.package.as_deref(), Some(anon));
    let ws = Workspace::new(&[("/fake/php/App/Box.php", NEW)]);
    assert_eq!(ws.defs("Box.php", "hi();", 0), vec![site("Box.php", 20, 28)]);
    // two anonymous classes are two classes
    let two = php("<?php\n$a = new class {};\n$b = new class {};\n");
    let classes: Vec<String> =
        two.symbols().iter().filter(|s| s.kind == SymKind::Class).map(|s| s.name.clone()).collect();
    assert_eq!(classes, ["class@anonymous:2:10", "class@anonymous:3:10"]);
}

/// A bare call in a method calls a function, never a method of the class:
/// PHP calls a method only through a receiver (`$this->foo()`,
/// `self::foo()`), so the class body's names are not in force in its
/// methods — a named class's or an anonymous one's. An anonymous class's
/// constructor arguments are code of the scope it is written in.
#[cfg(feature = "php")]
#[test]
fn a_bare_call_in_a_method_never_names_a_method() {
    use crate::model::file_analysis::RefKind;
    let src = "<?php
class A {
    public function foo() {}
    public function g() { foo(); $this->foo(); }
}
function make($a) {
    return new class($a) {
        public function bar() {}
        public function h() { bar(); }
    };
}
";
    let fa = php(src);
    let locals: Vec<(String, bool)> = call_invokes(&fa).into_iter().map(|(n, _, local, _)| (n, local)).collect();
    assert_eq!(locals, [("foo".to_string(), false), ("bar".to_string(), false)]);
    let ws = Workspace::new(&[("/fake/php/A.php", src)]);
    assert_eq!(ws.defs("A.php", "foo(); $this", 0), Sites::new(), "no function `foo`");
    assert_eq!(ws.defs("A.php", "foo(); }", 0), vec![site("A.php", 2, 20)], "the receiver's method");
    assert_eq!(ws.defs("A.php", "bar(); }", 0), Sites::new(), "no function `bar`");
    let seen = |needle: &str| -> Vec<String> {
        let scope = fa.scope_at(at(src, needle, 0)).unwrap();
        fa.bindings_seen_from(scope).iter().map(|s| s.name.clone()).collect()
    };
    assert!(!seen("foo(); $this").iter().any(|n| n == "foo" || n == "g"), "{:?}", seen("foo(); $this"));
    assert!(!seen("bar(); }").iter().any(|n| n == "bar" || n == "h"), "{:?}", seen("bar(); }"));
    let a = fa.symbols().iter().find(|s| s.kind == SymKind::Variable && s.name == "a").unwrap();
    let arg = fa
        .refs()
        .iter()
        .find(|r| matches!(r.kind, RefKind::Variable) && r.target_name == "a" && r.span.start.row == 6)
        .unwrap();
    assert_eq!(arg.resolved_symbol(), Some(a.id), "the argument reads the function's parameter");
}

/// An anonymous class has no spelling another file could write, so it is
/// not part of the file's cross-file surface: two files with one at the
/// same place keep two classes.
#[cfg(feature = "php")]
#[test]
fn an_anonymous_class_is_not_linkage_visible() {
    let fa = php(NEW);
    let anon = fa.symbols().iter().find(|s| s.name == "App\\class@anonymous:20:18").unwrap();
    assert!(!fa.is_linkage_visible(anon));
    let base = fa.symbols().iter().find(|s| s.name == "App\\Base").unwrap();
    assert!(fa.is_linkage_visible(base));
    let ws = Workspace::new(&[("/fake/php/App/Box.php", NEW), ("/fake/php/App/Crate.php", NEW)]);
    assert_eq!(ws.defs("Box.php", "hi();", 0), vec![site("Box.php", 20, 28)]);
    assert_eq!(ws.defs("Crate.php", "hi();", 0), vec![site("Crate.php", 20, 28)]);
}

/// `Foo()` calls the function `Foo` even where a class `Foo` is in scope:
/// PHP constructs with `new`, so the call is no reference to the class
/// and its value is no instance of it. (Python's `Foo()` is both —
/// `python_pack_tests::calling_a_class_names_it`.)
#[test]
fn calling_a_class_name_is_a_function_call() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    use crate::model::file_analysis::{RefKind, RenameKind, Span};
    use tree_sitter::Point;
    // the document's free-call pattern, which this pack does not carry yet
    let pack = LangPack {
        query_source: concat!(
            include_str!("../../queries/php/skeleton.scm"),
            "\n(function_call_expression function: (name) @ref.call",
            " arguments: (arguments) @arity.args) @expr.call\n",
            "(arguments (_) @arity.arg) @arity.args\n",
        ),
        ..php_pack()
    };
    let src = "<?php\nnamespace App;\nclass Foo {}\nclass Bar extends Foo {}\nFoo();\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_php::LANGUAGE_PHP.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let fa = extract(&tree, src.as_bytes(), &pack).unwrap().into_file_analysis();

    let call = fa
        .refs()
        .iter()
        .find(|r| matches!(r.kind, RefKind::FunctionCall) && r.target_name == "Foo")
        .expect("the call is a ref");
    assert_eq!(fa.class_named_by_call(call, None), None);
    assert!(
        !matches!(fa.rename_kind_at(Point::new(4, 1), None), Some(RenameKind::Package(_))),
        "the call renames as a call"
    );
    let call_span = Span { start: Point::new(4, 0), end: Point::new(4, 5) };
    assert_eq!(fa.expr_type_at_span(call_span, None), None);

    // the class's references, from its parent clause, leave the call out
    let path = std::path::PathBuf::from("/fake/php/App/Foo.php");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(path.clone(), fa);
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let store = OpenDocs::new();
    let cs = resolve(&store, &fa, FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path)), Point::new(3, 19), Some(&idx), OverrideScope::default());
    let mut rows: Vec<usize> = cs.rename_edits("Baz").unwrap().into_iter().map(|(l, _)| l.span.start.row).collect();
    rows.sort();
    assert_eq!(rows, [2, 3]);
}

/// Index `files` (path, source) through the php driver.
#[cfg(feature = "php")]
fn php_indexed(files: &[(&str, &str)]) -> crate::index::module_index::ModuleIndex {
    use crate::build::language_driver::LanguageRegistry;
    let driver = LanguageRegistry::compiled().for_path(std::path::Path::new("x.php")).unwrap();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    for (path, src) in files {
        let p = std::path::PathBuf::from(path);
        idx.insert_workspace_for_test(p.clone(), driver.analyze_with_path(src, Some(&p)));
    }
    idx
}

/// goto-def's (file, row, label) answers at `at` in `path`, and the hover
/// candidate's file.
#[cfg(feature = "php")]
fn php_landing(
    idx: &crate::index::module_index::ModuleIndex,
    path: &str,
    at: tree_sitter::Point,
) -> (Vec<(String, usize, Option<String>)>, Option<String>) {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let p = std::path::PathBuf::from(path);
    let fa = idx.workspace_file_for_test(&p).unwrap();
    let store = OpenDocs::new();
    let cs = resolve(&store, &fa, FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(p)), at, Some(idx), OverrideScope::default());
    let short = |k: &FileKey| match k {
        FileKey::Path(p) => p.strip_prefix("/fake/php").unwrap().display().to_string(),
        FileKey::Url(u, _) => u.to_string(),
    };
    (
        cs.definitions().iter().map(|d| (short(&d.key), d.span.start.row, d.label.clone())).collect(),
        cs.hover_candidate().map(|d| short(&d.key)),
    )
}

/// The member `name` on `class`, through `path`'s own scope.
#[cfg(feature = "php")]
fn php_member(
    idx: &crate::index::module_index::ModuleIndex,
    path: &str,
    class: &str,
) -> Option<crate::model::file_analysis::MethodResolution> {
    use crate::build::language_driver::LanguageRegistry;
    use crate::model::file_analysis::{CrossFileLookup, ScopedLookup};
    let fa = idx.workspace_file_for_test(std::path::Path::new(path)).unwrap();
    let base: &dyn CrossFileLookup = idx;
    let vis = LanguageRegistry::pack_visibility(&fa.language);
    let scoped = ScopedLookup::for_origin(base, &fa, None, vis);
    fa.resolve_method_in_ancestors(class, "name", Some(&scoped))
}

#[cfg(feature = "php")]
fn php_widening(idx: &crate::index::module_index::ModuleIndex, path: &str) -> Vec<(u32, u32, String)> {
    let fa = idx.workspace_file_for_test(std::path::Path::new(path)).unwrap();
    crate::lsp::symbols::found_by(crate::model::checks::Check::ResolvedByWidening, &fa, idx)
        .into_iter()
        .map(|d| (d.range.start.line, d.range.start.character, d.message.clone()))
        .collect()
}

const PHP_STRANGER: (&str, &str) =
    ("/fake/php/A/Model.php", "<?php\nnamespace A;\nclass Model { function name() {} }\n");
const PHP_LIB: (&str, &str) =
    ("/fake/php/Lib/Model.php", "<?php\nnamespace Lib;\nclass Model { function name() {} }\n");

/// A same-leaf class in a namespace that sorts first is registered for
/// widening, yet goto-def, hover and the member walk land on the class
/// the `use` row names.
#[cfg(feature = "php")]
#[test]
fn a_same_leaf_class_never_competes_with_the_identity() {
    use crate::model::file_analysis::{CrossFileLookup, MethodResolution};
    use tree_sitter::Point;
    let user = ("/fake/php/App/User.php", "<?php\nnamespace App;\nuse Lib\\Model;\nclass User extends Model {}\n");
    let idx = php_indexed(&[PHP_STRANGER, PHP_LIB, user]);
    assert_eq!(idx.leaf_def_candidates("Model").len(), 2, "the leaf is registered");
    assert!(idx.def_candidates("Model", Acquire::Land).is_empty(), "and answers no name lookup");
    for at in [Point::new(2, 8), Point::new(3, 19)] {
        let (defs, hover) = php_landing(&idx, user.0, at);
        assert_eq!(defs, [("Lib/Model.php".to_string(), 2, None)], "goto-def from {at:?}");
        assert_eq!(hover.as_deref(), Some("Lib/Model.php"), "hover from {at:?}");
    }
    assert!(matches!(
        php_member(&idx, user.0, "App\\User"),
        Some(MethodResolution::CrossFile { ref class, widened: false, .. }) if class == "Lib\\Model"
    ));
    assert!(php_widening(&idx, user.0).is_empty());
}

/// `use Vendor\Model;` with no `Vendor\Model` indexed: the class answers
/// through its leaf, labeled, the member it finds is stamped widened, and
/// the diagnostic fires on each class token naming it — the `use` row's
/// leaf and the parent clause. Indexing `Vendor\Model` ends it.
#[cfg(feature = "php")]
#[test]
fn an_unindexed_identity_widens_to_its_leaf_out_loud() {
    use crate::model::file_analysis::MethodResolution;
    use tree_sitter::Point;
    let sub = ("/fake/php/App/Sub.php", "<?php\nnamespace App;\nuse Vendor\\Model;\nclass Sub extends Model {}\n");
    let idx = php_indexed(&[PHP_STRANGER, sub]);
    let (defs, hover) = php_landing(&idx, sub.0, Point::new(3, 19));
    assert_eq!(
        defs,
        [("A/Model.php".to_string(), 2, Some("widened: `A\\Model` stands in for `Vendor\\Model`".to_string()))]
    );
    assert_eq!(hover.as_deref(), Some("A/Model.php"));
    assert!(matches!(
        php_member(&idx, sub.0, "App\\Sub"),
        Some(MethodResolution::CrossFile { ref class, widened: true, .. }) if class == "A\\Model"
    ));
    let msg = "nothing indexed declares `Vendor\\Model`; resolved by its leaf to `A\\Model`".to_string();
    assert_eq!(php_widening(&idx, sub.0), [(2, 11, msg.clone()), (3, 18, msg)]);

    let vendor = ("/fake/php/Vendor/Model.php", "<?php\nnamespace Vendor;\nclass Model { function name() {} }\n");
    let idx = php_indexed(&[PHP_STRANGER, vendor, sub]);
    let (defs, _) = php_landing(&idx, sub.0, Point::new(3, 19));
    assert_eq!(defs, [("Vendor/Model.php".to_string(), 2, None)]);
    assert!(matches!(
        php_member(&idx, sub.0, "App\\Sub"),
        Some(MethodResolution::CrossFile { ref class, widened: false, .. }) if class == "Vendor\\Model"
    ));
    assert!(php_widening(&idx, sub.0).is_empty());
}

const PHP_LIB_FNS: (&str, &str) =
    ("/fake/php/Lib/lib.php", "<?php\nnamespace Lib;\nfunction helper() { return 1; }\nfunction only() {}\n");
const PHP_OTHER_FNS: (&str, &str) = ("/fake/php/Other/other.php", "<?php\nnamespace Other;\nfunction helper() { return 'x'; }\n");

/// A function is its namespace-qualified identity across files, as a class
/// is: a `use function` row binds its leaf to the function it names, a
/// qualified call names one function, and a same-leaf function of another
/// namespace — even one that sorts first — never answers for it. A call
/// whose identity nothing indexed declares widens to its leaf out loud.
#[cfg(feature = "php")]
#[test]
fn a_function_is_its_identity_across_files() {
    use tree_sitter::Point;
    let a = (
        "/fake/php/App/a.php",
        "<?php\nnamespace App;\nuse function Other\\helper;\nfunction caller() {\n    helper();\n    \\Lib\\helper();\n    only();\n}\n",
    );
    let idx = php_indexed(&[PHP_LIB_FNS, PHP_OTHER_FNS, a]);
    let lands = |at: Point| php_landing(&idx, a.0, at);
    let other = (vec![("Other/other.php".to_string(), 2, None)], Some("Other/other.php".to_string()));
    assert_eq!(lands(Point::new(4, 4)), other, "a bare call through its `use function` row");
    assert_eq!(lands(Point::new(2, 19)), other, "the row's own leaf");
    assert_eq!(lands(Point::new(5, 9)).0, [("Lib/lib.php".to_string(), 2, None)], "a qualified call");
    assert_eq!(
        lands(Point::new(6, 4)).0,
        [("Lib/lib.php".to_string(), 3, Some("widened: `Lib\\only` stands in for `App\\only`".to_string()))]
    );
    let msg = "nothing indexed declares `App\\only`; resolved by its leaf to `Lib\\only`".to_string();
    assert_eq!(php_widening(&idx, a.0), [(6, 4, msg)]);

    // rename and references keep to the function: the row's leaf and the
    // bare call go with `Other\helper`, the qualified call with `Lib\helper`
    let ws = Workspace::new(&[PHP_LIB_FNS, PHP_OTHER_FNS, a]);
    assert_eq!(
        ws.renames("other.php", "helper", 0),
        [site("a.php", 2, 19), site("a.php", 4, 4), site("other.php", 2, 9)]
    );
    assert_eq!(ws.renames("lib.php", "helper", 0), [site("a.php", 5, 9), site("lib.php", 2, 9)]);
}

/// `$response` and `response()` are two names. In a workspace that spells
/// both, a call reaches the function, a variable read never does, and a
/// rename of either leaves the other alone.
#[cfg(feature = "php")]
#[test]
fn a_variable_is_never_the_function_of_its_name() {
    let index = "<?php\n$response = 3;\necho $response;\n";
    let helpers = "<?php\nfunction response() { return 'ok'; }\n";
    let page = "<?php\nnamespace App;\nresponse();\n";
    let both = Workspace::new(&[("a_index.php", index), ("helpers.php", helpers), ("page.php", page)]);
    assert_eq!(both.defs("page.php", "response();", 1), [site("helpers.php", 1, 9)]);
    assert_eq!(both.renames("helpers.php", "response()", 1), [site("helpers.php", 1, 9), site("page.php", 2, 0)]);
    assert_eq!(both.renames("a_index.php", "$response =", 1), [site("a_index.php", 1, 1), site("a_index.php", 2, 6)]);

    let only_variable = Workspace::new(&[("a_index.php", index), ("page.php", page)]);
    assert_eq!(only_variable.defs("page.php", "response();", 1), []);
    let only_function = Workspace::new(&[("helpers.php", helpers), ("view.php", "<?php\nfunction show() { return $response; }\n")]);
    assert_eq!(only_function.defs("view.php", "$response;", 1), []);
}

/// Two files that each declare a function are told apart by which of them
/// runs with the caller, whether it is the caller that loads the file or a
/// file that loads them both.
#[cfg(feature = "php")]
#[test]
fn a_function_two_files_declare_is_the_one_that_runs_with_the_caller() {
    let ws = Workspace::new(&[
        ("/w/admin/noop.php", "<?php\nfunction __($t) {}\n"),
        ("/w/admin/load.php", "<?php\nrequire __DIR__ . '/noop.php';\n__('x');\n"),
        ("/w/inc/l10n.php", "<?php\n\nfunction __($t) { return $t; }\n"),
        ("/w/inc/post.php", "<?php\nfunction title() { return __('t'); }\n"),
        ("/w/index.php", "<?php\nrequire ABSPATH . 'inc/l10n.php';\nrequire dirname(__FILE__) . '/inc/post.php';\n__('i');\n"),
    ]);
    assert_eq!(ws.defs("index.php", "__('i')", 0), [site("l10n.php", 2, 9)]);
    assert_eq!(ws.defs("post.php", "__('t')", 0), [site("l10n.php", 2, 9)]);
    assert_eq!(ws.defs("load.php", "__('x')", 0), [site("noop.php", 1, 9)]);
}

/// A file that runs under many pages and under the script that stubs its
/// functions out calls the ones most of its programs run, and may call the
/// stubs.
#[cfg(feature = "php")]
#[test]
fn a_file_of_several_programs_calls_what_most_of_them_run() {
    let page = "<?php\nrequire __DIR__ . '/load.php';\n";
    let ws = Workspace::new(&[
        ("/w/a/noop.php", "<?php\nfunction __($t) {}\n"),
        ("/w/a/scripts.php", "<?php\nrequire __DIR__ . '/noop.php';\nrequire __DIR__ . '/../media.php';\n"),
        ("/w/l10n.php", "<?php\n\nfunction __($t) { return $t; }\n"),
        ("/w/load.php", "<?php\nrequire __DIR__ . '/l10n.php';\nrequire __DIR__ . '/media.php';\n"),
        ("/w/media.php", "<?php\nfunction title() { return __('t'); }\n"),
        ("/w/one.php", page),
        ("/w/two.php", page),
    ]);
    assert_eq!(ws.defs("media.php", "__('t')", 0), [site("l10n.php", 2, 9), site("noop.php", 1, 9)]);
}

/// `main` is a name like any other where files don't share a package: a
/// function so called is found whether or not its file runs with the caller.
#[cfg(feature = "php")]
#[test]
fn a_php_function_called_main_is_found_in_a_file_nothing_loads() {
    let ws = Workspace::new(&[("/w/a.php", "<?php\nfunction main() {}\n"), ("/w/b.php", "<?php\nmain();\n")]);
    assert_eq!(ws.defs("b.php", "main()", 0), [site("a.php", 1, 9)]);
}

/// An imported function's alias is its own spelling: a rename of the
/// function rewrites the row's leaf and leaves the alias and the calls
/// spelled with it alone, and a call through the alias still lands.
#[cfg(feature = "php")]
#[test]
fn an_aliased_function_import_keeps_its_alias_on_rename() {
    let a = ("/fake/php/App/a.php", "<?php\nnamespace App;\nuse function Lib\\helper as h;\nh();\n");
    let idx = php_indexed(&[PHP_LIB_FNS, PHP_OTHER_FNS, a]);
    assert_eq!(php_landing(&idx, a.0, tree_sitter::Point::new(3, 0)).0, [("Lib/lib.php".to_string(), 2, None)]);
    let ws = Workspace::new(&[PHP_LIB_FNS, PHP_OTHER_FNS, a]);
    assert_eq!(ws.renames("lib.php", "helper", 0), [site("a.php", 2, 17), site("lib.php", 2, 9)]);
}

/// A bare call looks up the namespace in force's function first and the
/// global one only when the namespace declares none — PHP's own order,
/// across files.
#[cfg(feature = "php")]
#[test]
fn a_bare_call_tries_its_namespace_then_the_global_function() {
    use tree_sitter::Point;
    let global = ("/fake/php/0/global.php", "<?php\nfunction twice() {}\nfunction gone() {}\n");
    let own = ("/fake/php/App/own.php", "<?php\nnamespace App;\nfunction twice() {}\n");
    let b = ("/fake/php/App/b.php", "<?php\nnamespace App;\ntwice();\ngone();\n");
    let idx = php_indexed(&[global, own, b]);
    assert_eq!(php_landing(&idx, b.0, Point::new(2, 0)).0, [("App/own.php".to_string(), 2, None)]);
    assert_eq!(php_landing(&idx, b.0, Point::new(3, 0)).0, [("0/global.php".to_string(), 2, None)]);
    assert!(php_widening(&idx, b.0).is_empty());
}

/// `$this` is a reference to the object its method runs on: hover names
/// the enclosing class and goto-def lands on it, in a closure of the
/// method too, and it is no name a rename may rewrite.
#[cfg(feature = "php")]
#[test]
fn this_hovers_as_its_enclosing_class() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let src = "<?php\nnamespace App;\nclass Box {\n    public function me() { return $this; }\n    public function later() { return fn() => $this; }\n}\n";
    let path = "/fake/php/App/Box.php";
    let idx = php_indexed(&[(path, src)]);
    let fa = idx.workspace_file_for_test(std::path::Path::new(path)).unwrap();
    let docs = OpenDocs::new();
    for needle in ["this; }\n    public", "this; }\n}"] {
        let point = at(src, needle, 0);
        let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from(path)));
        let cs = resolve(&docs, &fa, key, point, Some(&idx), OverrideScope::default()).with_source(src);
        let hover = crate::lsp::symbols::pack_hover_markdown(&cs, "php").unwrap_or_default();
        assert!(hover.contains("class Box"), "{needle}: {hover}");
        assert_eq!(php_landing(&idx, path, point).0, [("App/Box.php".to_string(), 2, None)], "{needle}");
        assert_eq!(cs.renameable(), Ok(false), "{needle}");
    }
}

/// C++'s `this` is the same reference: hover names the enclosing class and
/// goto-def lands on it, in an out-of-line body (whose class is its
/// qualifier's) and in a lambda that captures it, and no rename rewrites
/// it.
#[cfg(feature = "cpp")]
#[test]
fn cpp_this_hovers_as_its_enclosing_class() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let src = "class W {\n  int n;\n  int get() { return this->n; }\n  void later() { auto f = [this] { return this->n; }; }\n  void set(int v);\n};\nvoid W::set(int v) { this->n = v; }\n";
    let path = std::path::PathBuf::from("/fake/cpp/w.cpp");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let driver = crate::build::language_driver::LanguageRegistry::compiled();
    idx.insert_workspace_for_test(path.clone(), driver.for_path(&path).unwrap().analyze_with_path(src, Some(&path)));
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let docs = OpenDocs::new();
    for needle in ["this->n; }\n  void later", "this->n; }; }", "this->n = v"] {
        let point = at(src, needle, 0);
        let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(path.clone()));
        let cs = resolve(&docs, &fa, key, point, Some(&idx), OverrideScope::default()).with_source(src);
        let hover = crate::lsp::symbols::pack_hover_markdown(&cs, "cpp").unwrap_or_default();
        assert!(hover.contains("class W"), "{needle}: {hover}");
        let defs: Vec<usize> = cs.definitions().iter().map(|d| d.span.start.row).collect();
        assert_eq!(defs, [0], "{needle}");
        assert_eq!(cs.renameable(), Ok(false), "{needle}");
    }
}

/// A `static` member function runs on no object. Every site that refers
/// to one comes up empty in its body: `this` has no ref, no value and no
/// member place, and a bare instance member is no `this->n`. What names the
/// class still answers there: a bare static member, a bare static sibling.
#[cfg(feature = "cpp")]
#[test]
fn cpp_a_static_member_function_runs_on_no_object() {
    use crate::model::file_analysis::{Binding, InferredType, Span};
    let src = "class W {\n  int n;\n  static int c;\n  int get() { return this->n; }\n  static int helper() { return 1; }\n  static int make() { int a = std::move(this->n); int b = std::move(n); return a + b + c + helper(); }\n};\n";
    let path = std::path::PathBuf::from("/fake/cpp/w.cpp");
    let fa = crate::build::language_driver::LanguageRegistry::compiled().for_path(&path).unwrap().analyze_with_path(src, Some(&path));
    let sym = |name: &str| fa.symbols().iter().find(|s| s.name == name).unwrap_or_else(|| panic!("{name}"));
    let this_at = |needle| {
        let start = at(src, needle, 0);
        Span { start, end: tree_sitter::Point { row: start.row, column: start.column + 4 } }
    };
    // the object a method runs on, for contrast
    let get = this_at("this->n; }\n  static int helper");
    assert!(fa.ref_at(get.start).is_some());
    assert_eq!(fa.expr_type_at_span(get, None), Some(InferredType::ClassName("W".into())));
    let make = this_at("this->n); int b");
    assert!(fa.ref_at(make.start).is_none(), "{:?}", fa.ref_at(make.start));
    assert_eq!(fa.expr_type_at_span(make, None), None, "`this` has no value");
    let on_make: Vec<_> =
        fa.pack.moved_from.iter().filter(|m| m.place.root == Binding::Receiver(sym("make").id)).map(|m| &m.place).collect();
    assert!(on_make.is_empty(), "no member place of `this`, spelled or elided: {on_make:?}");
    let bound = |needle| fa.ref_at(at(src, needle, 0)).and_then(|r| r.resolved_symbol());
    assert_eq!(bound("n); return"), None, "a bare instance member names nothing");
    assert_eq!(bound("c + helper"), Some(sym("c").id), "a bare static member is the class's");
    assert!(sym("c").flags.contains(crate::model::file_analysis::SymbolFlags::STATIC));
    let helper = fa.ref_at(at(src, "helper(); }", 0)).expect("the sibling call");
    assert!(
        matches!(&helper.binding, Some(crate::model::file_analysis::RefBinding::Function { package }) if package == "W"),
        "a bare static sibling is the class's: {:?}",
        helper.binding
    );
}

/// php's `$this` in a `static function` follows the same rule: no ref, no
/// value, no member place; `self::` still names the class.
#[cfg(feature = "php")]
#[test]
fn php_a_static_method_runs_on_no_object() {
    use crate::model::file_analysis::{Binding, InferredType, PathStep, Place};
    let src = "<?php
class W {
    private ?array $items;
    private static ?W $inst = null;
    public function get() { $mine = $this; return $mine; }
    public static function make() {
        $x = $this;
        if (!isset($this->items)) { $first = 1; }
        if (self::$inst === null) { $second = 1; }
        return $x;
    }
}
";
    let fa = php(src);
    let make = fa.symbols().iter().find(|s| s.name == "make" && s.kind == SymKind::Method).unwrap().id;
    assert!(fa.ref_at(at(src, "$this;\n        if", 1)).is_none());
    let var = |name, needle| fa.inferred_type_via_bag(name, at(src, needle, 0));
    assert!(var("mine", "return $mine").is_some(), "the object a method runs on, for contrast");
    assert_eq!(var("x", "return $x"), None, "`$this` has no value");
    let member = |name: &str| Place { root: Binding::Receiver(make), path: vec![PathStep::Member(name.into())] };
    assert_eq!(fa.place_type_at(&member("items"), crate::model::witnesses::ReadPoint::position(at(src, "$first", 0)), None), None, "`$this->items` has no place");
    let self_at = at(src, "self::$inst", 0);
    let self_span = crate::model::file_analysis::Span { start: self_at, end: tree_sitter::Point { row: self_at.row, column: self_at.column + 4 } };
    assert_eq!(fa.expr_type_at_span(self_span, None), Some(InferredType::ClassName(ObjectOf::exactly("W"))), "`self` names the class");
}

/// A declaration's hover shows the value its own binding holds: an
/// enumerator its enum, a data member its declared type.
#[cfg(feature = "cpp")]
#[test]
fn cpp_declaration_hovers_show_their_own_binding_type() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let src = "enum Color { RED, GREEN };\ntypedef enum { ON, OFF } Mode;\nstruct Box {\n  Color tint;\n};\n";
    let path = std::path::PathBuf::from("/fake/cpp/decls.cpp");
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let driver = crate::build::language_driver::LanguageRegistry::compiled();
    idx.insert_workspace_for_test(path.clone(), driver.for_path(&path).unwrap().analyze_with_path(src, Some(&path)));
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let docs = OpenDocs::new();
    for (needle, want, kind) in [("RED", "RED: Color", "*enumerator*"), ("OFF", "OFF: Mode", "*enumerator*"), ("tint", "tint: Color", "*field*")] {
        let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(path.clone()));
        let cs = resolve(&docs, &fa, key, at(src, needle, 0), Some(&idx), OverrideScope::default()).with_source(src);
        let hover = crate::lsp::symbols::pack_hover_markdown(&cs, "cpp").unwrap_or_default();
        assert!(hover.contains(want) && hover.contains(kind), "{needle}: {hover}");
    }
}

/// (namespace, start row, end row) of every lane section, in write order.
fn lane(fa: &FileAnalysis) -> Vec<(&str, usize, usize)> {
    fa.namespace_ranges.iter().map(|r| (r.namespace.as_str(), r.span.start.row, r.span.end.row)).collect()
}

#[cfg(feature = "php")]
#[test]
fn statement_namespaces_fill_the_lane_and_a_method_belongs_to_its_class() {
    let fa = php("<?php
namespace A;
class X {
    function m() { return 1; }
}
namespace B;
function f() { return 2; }
");
    assert_eq!(lane(&fa), vec![("A", 1, 5), ("B", 5, 7)]);
    let in_m = tree_sitter::Point::new(3, 20);
    // The namespace is not the class: `$this` in `m` is `A\X`.
    assert_eq!(fa.package_at(in_m), Some("A\\X"));
    assert_eq!(fa.namespace_at(in_m), Some("A"));
    assert_eq!(fa.namespace_at(tree_sitter::Point::new(6, 16)), Some("B"));
}

#[cfg(feature = "php")]
#[test]
fn braced_namespaces_cover_their_bodies() {
    let fa = php("<?php
namespace A {
    class X {
        function m() { return 1; }
    }
}
namespace B {
    function f() { return 2; }
}
");
    assert_eq!(lane(&fa), vec![("A", 1, 5), ("B", 6, 8)]);
    let in_m = tree_sitter::Point::new(3, 24);
    assert_eq!(fa.package_at(in_m), Some("A\\X"));
    assert_eq!(fa.namespace_at(in_m), Some("A"));
    assert_eq!(fa.namespace_at(tree_sitter::Point::new(7, 20)), Some("B"));
}

/// A member call up an `extends` chain whose parent nothing indexes
/// (`use Vendor\Model;`) lands on the same-leaf stand-in's member, and
/// says so: the diagnostic fires on the class tokens naming the parent.
/// A rename from the call never reaches the stand-in's declaration.
#[cfg(feature = "php")]
#[test]
fn a_member_call_through_an_unindexed_parent_widens_out_loud() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let sub = ("/fake/php/App/Sub.php", "<?php\nnamespace App;\nuse Vendor\\Model;\nclass Sub extends Model {\n    function go() { $this->name(); }\n}\n");
    let idx = php_indexed(&[PHP_STRANGER, sub]);
    let call = at(sub.1, "name()", 0);
    let (defs, hover) = php_landing(&idx, sub.0, call);
    assert_eq!(defs, [("A/Model.php".to_string(), 2, None)]);
    assert_eq!(hover.as_deref(), Some("A/Model.php"));
    let widened = |row: u32, column: u32| {
        (row, column, "nothing indexed declares `Vendor\\Model`; resolved by its leaf to `A\\Model`".to_string())
    };
    assert_eq!(php_widening(&idx, sub.0), [widened(2, 11), widened(3, 18)]);
    let p = std::path::PathBuf::from(sub.0);
    let fa = idx.workspace_file_for_test(&p).unwrap();
    let store = OpenDocs::new();
    let cs = resolve(&store, &fa, FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(p.clone())), call, Some(&idx), OverrideScope::default());
    let edits: Vec<std::path::PathBuf> = cs
        .rename_edits("renamed")
        .unwrap()
        .into_iter()
        .map(|(l, _)| match l.key {
            FileKey::Path(p) => p.into_path_buf(),
            FileKey::Url(_, p) => p.into_path_buf(),
        })
        .collect();
    assert_eq!(edits, [p]);
}

/// A fully-qualified class spelling (`\Lib\Model`) names its identity:
/// goto-def lands on the declaration, never the declaring file's top, and
/// the spelling widens nothing.
#[cfg(feature = "php")]
#[test]
fn a_fully_qualified_class_spelling_lands_on_its_declaration() {
    let sub = ("/fake/php/App/Sub.php", "<?php\nnamespace App;\nclass Sub extends \\Lib\\Model {}\n");
    let idx = php_indexed(&[PHP_STRANGER, PHP_LIB, sub]);
    let (defs, hover) = php_landing(&idx, sub.0, tree_sitter::Point::new(2, 24));
    assert_eq!(defs, [("Lib/Model.php".to_string(), 2, None)]);
    assert_eq!(hover.as_deref(), Some("Lib/Model.php"));
    assert!(php_widening(&idx, sub.0).is_empty());
}

/// A relative qualified parent (`Sub\Model` in `namespace App`) names
/// `App\Sub\Model`: goto-def lands on that declaration, never on the
/// file tops of the same-leaf classes.
#[cfg(feature = "php")]
#[test]
fn a_relative_qualified_parent_lands_on_its_resolved_class() {
    let model = ("/fake/php/App/Sub/Model.php", "<?php\nnamespace App\\Sub;\nclass Model { function name() {} }\n");
    let user = ("/fake/php/App/User.php", "<?php\nnamespace App;\nclass User extends Sub\\Model {}\n");
    let idx = php_indexed(&[PHP_STRANGER, PHP_LIB, model, user]);
    let (defs, hover) = php_landing(&idx, user.0, tree_sitter::Point::new(2, 23));
    assert_eq!(defs, [("App/Sub/Model.php".to_string(), 2, None)]);
    assert_eq!(hover.as_deref(), Some("App/Sub/Model.php"));
    assert!(php_widening(&idx, user.0).is_empty());
}

// `$this` is the receiver of the method around it, stated by the document:
// an object of that method's class. A function has no receiver.
/// One system types `$this`: one capture states it, one table names its
/// class, so its value is one witness.
#[cfg(feature = "php")]
#[test]
fn this_is_typed_once() {
    use crate::model::witnesses::WitnessAttachment as WA;
    let fa = php("<?php\nclass A {\n  function f() { return $this; }\n}\n");
    let this = Span { start: Point::new(2, 24), end: Point::new(2, 29) };
    let typed: Vec<_> = fa.witnesses.for_attachment(&WA::Expr(this)).into_iter().map(|w| w.source.clone()).collect();
    assert_eq!(typed.len(), 1, "one witness types `$this`: {typed:?}");
}

/// A call on a receiver that names a class dispatches on the receiver's
/// value, the one store of that class: no second, span-keyed copy picks a
/// named lookup. A forwarding call (`self::m()`) is the one that names its
/// lookup's class, the class its token names, since its receiver is the
/// method's own; the token's value is still that class.
#[cfg(feature = "php")]
#[test]
fn a_class_receiver_dispatches_on_its_value() {
    use crate::model::witnesses::{Callee, Lookup, WitnessAttachment as WA, WitnessPayload as WP};
    let fa = php("<?php\nclass A {\n  static function m() { return 1; }\n  function f() { return self::m(); }\n  function g() { return A::m(); }\n}\n");
    let calls = |call: Span| -> Vec<_> {
        fa.witnesses
            .for_attachment(&WA::Expr(call))
            .into_iter()
            .filter_map(|w| match &w.payload {
                WP::Invoke { callee: Callee::Method { lookup, .. }, receiver, .. } => Some((lookup.clone(), receiver.clone())),
                _ => None,
            })
            .collect()
    };
    let named = calls(Span { start: Point::new(4, 24), end: Point::new(4, 30) });
    assert_eq!(named, [(Lookup::Receiver, Some(WA::Expr(Span { start: Point::new(4, 24), end: Point::new(4, 25) })))]);
    let forwarded = calls(Span { start: Point::new(3, 24), end: Point::new(3, 33) });
    assert!(
        matches!(forwarded.as_slice(), [(Lookup::Named(c), Some(WA::Place(p)))] if c == "A" && p.is_variable()),
        "{forwarded:?}"
    );
    let recv = Span { start: Point::new(3, 24), end: Point::new(3, 28) };
    assert_eq!(fa.expr_type_at_span(recv, None), Some(InferredType::ClassName(ObjectOf::exactly("A"))));
}

#[cfg(feature = "php")]
#[test]
fn this_is_the_receiver_of_its_method() {
    let fa = php("<?php\nclass A {\n  function f() { return $this; }\n}\nfunction g() { return $this; }\n");
    let at = |row, col| fa.expr_type_at_span(Span { start: Point::new(row, col), end: Point::new(row, col + 5) }, None);
    assert_eq!(at(2, 24), Some(InferredType::ClassName("A".into())));
    assert_eq!(at(4, 22), None);
}

const READONLY: &str = "<?php
namespace App;

class Point {
    public readonly int $x;
    public int $plain;
    public function __construct(public readonly int $y) {
        $this->x = 1;
        $f = function () { $this->x = 2; };
    }
    public function copy(Point $other) {
        $other->x = 3;
        $f = function () { $this->x = 4; };
        $this->plain = 5;
    }
}

class Point3 extends Point {
    public function __construct() { $this->x = 6; }
    public function init() { $this->x = 7; }
}

readonly class Pair {
    public int $a;
    public function __construct(public int $b) {}
}

function outside(Point $p, Pair $q, $unknown) {
    $p->x = 8;
    $p->y += 1;
    $p->x++;
    $p->plain = 9;
    $unknown->x = 10;
    $q->a = 11;
    unset($q->b);
}

class Lazy {
    public readonly array $cache;
    public function get() { return $this->cache ??= []; }
}
function prime(Lazy $l) { $l->cache ??= []; }
";

/// `readonly` on a property or a promoted parameter, and every property a
/// `readonly class` declares, is the member's write-once flag.
#[cfg(feature = "php")]
#[test]
fn readonly_properties_carry_the_flag() {
    use crate::model::file_analysis::SymbolFlags as F;
    let fa = php(READONLY);
    let flags = |class: &str, name: &str| {
        fa.symbols()
            .iter()
            .find(|s| s.kind == SymKind::Field && s.name == name && s.package.as_deref() == Some(class))
            .unwrap()
            .flags
    };
    assert_eq!(flags("App\\Point", "x"), F::READONLY);
    assert_eq!(flags("App\\Point", "y"), F::READONLY);
    assert_eq!(flags("App\\Point", "plain"), F::empty());
    assert_eq!(flags("App\\Pair", "a"), F::READONLY);
    assert_eq!(flags("App\\Pair", "b"), F::READONLY);
}

/// A readonly member written from outside its class family fails; inside
/// it, only a constructor (its own closures and a subclass's included) or a
/// `??=` lazy init sets it in good form, and a closure the constructor makes
/// after setting it would set it again. A receiver nothing types, or a
/// writable member, is no finding.
#[cfg(feature = "php")]
#[test]
fn readonly_writes_outside_the_class_or_its_constructors_are_reported() {
    use crate::model::file_analysis::MisplacedWriteKind::{AlreadySet, OutsideConstructor as InClass, OutsideFamily as Outside};
    let fa = php(READONLY);
    let found: Vec<_> = fa
        .misplaced_member_writes(None)
        .into_iter()
        .map(|w| (w.span.start.row, w.member, w.classes, w.kind))
        .collect();
    let at = |row: usize, member: &str, class: &str, kind| (row, member.to_string(), vec![class.to_string()], kind);
    assert_eq!(
        found,
        [
            at(8, "x", "App\\Point", AlreadySet),
            at(11, "x", "App\\Point", InClass),
            at(12, "x", "App\\Point", InClass),
            at(19, "x", "App\\Point", InClass),
            at(28, "x", "App\\Point", Outside),
            at(29, "y", "App\\Point", Outside),
            at(30, "x", "App\\Point", Outside),
            at(33, "a", "App\\Pair", Outside),
            at(34, "b", "App\\Pair", Outside),
            at(41, "cache", "App\\Lazy", Outside),
        ]
    );
}

/// PHP's warnings pass the same ignores Perl's do.
#[cfg(feature = "php")]
#[test]
fn an_ignore_comment_hides_a_php_warning() {
    use crate::lsp::symbols::DiagnosticOptions;
    let file = (
        "/fake/php/Point.php",
        "<?php\nclass Point { public readonly int $x; }\nfunction f(Point $p) {\n    // perl-lsp: ignore(readonly-write) a clone, not shared yet\n    $p->x = 1;\n    $p->x = 2;\n    f($p); // perl-lsp: ignore(readonly-write)\n}\n",
    );
    let idx = php_indexed(&[file]);
    let fa = idx.workspace_file_for_test(std::path::Path::new(file.0)).unwrap();
    let diags: Vec<_> = crate::lsp::symbols::collect_diagnostics(&fa, &idx, DiagnosticOptions::default())
        .into_iter()
        .map(|d| (d.range.start.line, d.message))
        .collect();
    assert_eq!(
        diags,
        [
            (5, "`x` of Point cannot be set from outside Point or a subclass".to_string()),
            (6, "nothing to ignore here: this statement has no `readonly-write`".to_string()),
        ]
    );
}

/// The lane answers through the index: a write in one file to a readonly
/// member another file declares names the member and its class, a warning
/// from outside the class and a hint from a subclass method.
#[cfg(feature = "php")]
#[test]
fn a_readonly_write_across_files_is_reported() {
    use crate::lsp::symbols::DiagnosticOptions;
    let point = ("/fake/php/App/Point.php", "<?php\nnamespace App;\nclass Point { public readonly int $x; }\n");
    let user = (
        "/fake/php/App/Use.php",
        "<?php\nnamespace App;\nclass Other { function f(Point $p) { $p->x = 1; } }\nclass Sub extends Point { function g() { $this->x = 2; } }\n",
    );
    let idx = php_indexed(&[point, user]);
    let fa = idx.workspace_file_for_test(std::path::Path::new(user.0)).unwrap();
    let diags: Vec<_> = crate::lsp::symbols::collect_diagnostics(&fa, &idx, DiagnosticOptions::default())
        .into_iter()
        .filter(|d| d.code == Some(tower_lsp::lsp_types::NumberOrString::String("readonly-write".into())))
        .map(|d| (d.range.start.line, d.severity, d.message))
        .collect();
    use tower_lsp::lsp_types::DiagnosticSeverity as S;
    assert_eq!(
        diags,
        [
            (
                2,
                Some(S::WARNING),
"`x` of App\\Point cannot be set from outside App\\Point or a subclass".to_string()
            ),
            (3, Some(S::HINT), "readonly property `x` of App\\Point is set outside the constructor".to_string()),
        ]
    );
}

const SET_SCOPES: &str = "<?php
namespace App;

class Point {
    public public(set) readonly int $open;
    public private(set) readonly int $own;
    public protected(set) int $kin;
    public private(set) int $mine;
    public function __construct(private(set) int $p) {
        $this->own = 1;
    }
    public function move() {
        $this->mine = 2;
        $this->own = 3;
    }
}

class Point3 extends Point {
    public function __construct() {
        $this->own = 4;
        $this->kin = 5;
        $this->mine = 6;
        $this->p = 7;
    }
}

function outside(Point $q) {
    $q->open = 8;
    $q->kin = 9;
    $q->mine = 10;
    $q->p = 11;
}
";

/// A `(set)` visibility is the member's set scope, on a property and on a
/// promoted parameter alike; a readonly member stating none keeps its
/// class family, and get visibility alone states no set scope.
#[cfg(feature = "php")]
#[test]
fn set_visibility_is_the_members_set_scope() {
    use crate::model::file_analysis::{AccessScope, SymbolFlags as F};
    let fa = php(SET_SCOPES);
    let flags = |name: &str| {
        fa.symbols()
            .iter()
            .find(|s| s.kind == SymKind::Field && s.name == name && s.package.as_deref() == Some("App\\Point"))
            .unwrap()
            .flags
    };
    assert_eq!(flags("open"), F::READONLY | F::SET_PUBLIC);
    assert_eq!(flags("own"), F::READONLY | F::SET_PRIVATE);
    assert_eq!(flags("kin"), F::SET_PROTECTED);
    assert_eq!(flags("mine"), F::SET_PRIVATE);
    assert_eq!(flags("p"), F::SET_PRIVATE);
    let scope = |name: &str| flags(name).set_scope();
    assert_eq!(
        ["open", "own", "kin", "mine", "p"].map(scope),
        [AccessScope::Anywhere, AccessScope::Class, AccessScope::Family, AccessScope::Class, AccessScope::Class]
    );
    assert_eq!(php(READONLY).symbols().iter().find(|s| s.name == "x").unwrap().flags.set_scope(), AccessScope::Family);
    assert_eq!(php(READONLY).symbols().iter().find(|s| s.name == "plain").unwrap().flags.set_scope(), AccessScope::Anywhere);
}

/// A write outside the member's set scope fails, whether or not the member
/// is write-once: `private(set)` shuts out a subclass, `protected(set)`
/// admits it, `public(set)` admits anyone. Only a write-once member has a
/// constructor to be set in, and once the constructor sets it a method
/// sets it again.
#[cfg(feature = "php")]
#[test]
fn writes_outside_the_set_scope_are_reported() {
    use crate::model::file_analysis::MisplacedWriteKind::{AlreadySet, OutsideClass, OutsideFamily};
    let fa = php(SET_SCOPES);
    let found: Vec<_> = fa
        .misplaced_member_writes(None)
        .into_iter()
        .map(|w| (w.span.start.row, w.member, w.kind))
        .collect();
    let at = |row: usize, member: &str, kind| (row, member.to_string(), kind);
    assert_eq!(
        found,
        [
            at(13, "own", AlreadySet),
            at(19, "own", OutsideClass),
            at(21, "mine", OutsideClass),
            at(22, "p", OutsideClass),
            at(28, "kin", OutsideFamily),
            at(29, "mine", OutsideClass),
            at(30, "p", OutsideClass),
        ]
    );
}

/// A readonly member starts each method as the constructor left it: a write
/// where every way through the constructor set it sets it again, and fails;
/// one where some way leaves it unset (a branch, an early `return`) is only
/// set outside the constructor; one where none sets it initialises it. A
/// promoted parameter is set as the constructor begins, and `__clone` runs
/// on an object no constructor built.
#[cfg(feature = "php")]
#[test]
fn a_readonly_member_the_constructor_set_is_set_again() {
    use crate::model::file_analysis::MisplacedWriteKind::{AlreadySet, OutsideConstructor};
    let fa = php("<?php
class A {
    public readonly int $x;
    public readonly int $y;
    public readonly int $z;
    public readonly int $w;
    public function __construct(public readonly int $p, bool $c) {
        $this->x = 1;
        $this->x = 2;
        if ($c) { $this->y = 3; }
        if ($c) { return; }
        $this->z = 4;
    }
    public function m() {
        $this->x = 5;
        $this->y = 6;
        $this->z = 7;
        $this->w = 8;
        $this->p = 9;
    }
    public function __clone() { $this->x = 10; }
}
");
    let found: Vec<_> = fa
        .misplaced_member_writes(None)
        .into_iter()
        .map(|w| (w.span.start.row, w.member, w.kind))
        .collect();
    let at = |row: usize, member: &str, kind| (row, member.to_string(), kind);
    assert_eq!(
        found,
        [
            at(8, "x", AlreadySet),
            at(14, "x", AlreadySet),
            at(15, "y", OutsideConstructor),
            at(16, "z", OutsideConstructor),
            at(18, "p", AlreadySet),
            at(20, "x", OutsideConstructor),
        ]
    );
}

/// A value nothing types says neither set nor unset, and a write in a
/// closure sets the member only if the closure runs: neither makes a later
/// write a certain error.
#[cfg(feature = "php")]
#[test]
fn an_unknown_or_closure_write_is_not_surely_set() {
    use crate::model::file_analysis::MisplacedWriteKind::OutsideConstructor;
    let fa = php("<?php
class A {
    public readonly int $x;
    public readonly int $y;
    public function __construct($v) {
        $this->x = $v;
        $f = function () { $this->y = 1; };
    }
    public function m() { $this->x = 2; $this->y = 3; }
}
");
    let found: Vec<_> = fa
        .misplaced_member_writes(None)
        .into_iter()
        .map(|w| (w.span.start.row, w.member, w.kind))
        .collect();
    assert_eq!(found, [(8, "x".to_string(), OutsideConstructor), (8, "y".to_string(), OutsideConstructor)]);
}

/// The warning names the set scope it is outside: the class alone, or the
/// class and its subclasses.
#[cfg(feature = "php")]
#[test]
fn a_set_scope_warning_names_its_scope() {
    use crate::lsp::symbols::DiagnosticOptions;
    let point = (
        "/fake/php/App/Point.php",
        "<?php\nnamespace App;\nclass Point { public private(set) int $x; public protected(set) int $y; }\n",
    );
    let user = ("/fake/php/App/Use.php", "<?php\nnamespace App;\nfunction f(Point $p) { $p->x = 1; $p->y = 2; }\n");
    let idx = php_indexed(&[point, user]);
    let fa = idx.workspace_file_for_test(std::path::Path::new(user.0)).unwrap();
    let messages: Vec<_> = crate::lsp::symbols::collect_diagnostics(&fa, &idx, DiagnosticOptions::default())
        .into_iter()
        .filter(|d| d.code == Some(tower_lsp::lsp_types::NumberOrString::String("readonly-write".into())))
        .map(|d| d.message)
        .collect();
    assert_eq!(
        messages,
        [
            "`x` of App\\Point cannot be set from outside App\\Point",
            "`y` of App\\Point cannot be set from outside App\\Point or a subclass",
        ]
    );
}

/// A trait's `private(set)` member is the composing class's own, so the
/// composer's methods may set it.
#[cfg(feature = "php")]
#[test]
fn a_traits_private_set_member_is_its_composers() {
    let fa = php("<?php
trait HasId { public private(set) int $id; }
class User {
    use HasId;
    public function assign() { $this->id = 1; }
}
function f(User $u) { $u->id = 2; }
");
    let found: Vec<_> = fa.misplaced_member_writes(None).into_iter().map(|w| w.span.start.row).collect();
    assert_eq!(found, [6]);
}

/// PHP's protected reaches up the lineage as well as down: a parent's
/// method sets a `protected(set)` member its child declares, and a write-once
/// one in good form only from a constructor. A sibling class shares neither
/// lineage, and `private(set)` stays its declaring class's alone.
#[cfg(feature = "php")]
#[test]
fn a_parent_may_set_its_childs_protected_set_member() {
    use crate::model::file_analysis::MisplacedWriteKind::{OutsideClass, OutsideConstructor, OutsideFamily};
    let fa = php("<?php
namespace App;
class Base {
    public function __construct(Kid $k) { $k->once = 1; }
    public function reset(Kid $k) { $k->kin = 1; $k->own = 2; $k->once = 3; }
}
class Kid extends Base {
    public protected(set) int $kin;
    public private(set) int $own;
    public readonly int $once;
}
class Sibling extends Base {
    public function poke(Kid $k) { $k->kin = 4; }
}
function outside(Kid $k) { $k->kin = 5; }
");
    let found: Vec<_> = fa
        .misplaced_member_writes(None)
        .into_iter()
        .map(|w| (w.span.start.row, w.member, w.kind))
        .collect();
    let at = |row: usize, member: &str, kind| (row, member.to_string(), kind);
    assert_eq!(
        found,
        [
            at(4, "own", OutsideClass),
            at(4, "once", OutsideConstructor),
            at(12, "kin", OutsideFamily),
            at(14, "kin", OutsideFamily),
        ]
    );
}

/// Each method-call receiver `m` is read on, by its row, as the class it
/// dispatches on.
#[cfg(feature = "php")]
fn dispatch_rows(fa: &FileAnalysis, method: &str) -> Vec<(usize, Option<String>)> {
    let mut out: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == method && matches!(r.kind, crate::model::file_analysis::RefKind::MethodCall { .. }))
        .map(|r| (r.span.start.row, fa.method_call_invocant_type(r, None).and_then(|t| t.class_name().map(str::to_string))))
        .collect();
    out.sort();
    out
}

/// `instanceof` proves its subject is the class named, through the
/// use-map, where it holds: in the arm it enters, and after an `if` that
/// leaves the block when it fails. A failed `instanceof` proves nothing.
#[cfg(feature = "php")]
#[test]
fn instanceof_narrows_where_it_holds() {
    let src = "<?php
namespace App;
use Lib\\Foo;
function f($x, $y) {
    if ($x instanceof Foo) {
        $x->run();
    } else {
        $x->other();
    }
    $x->tail();
    if (!$y instanceof Foo) {
        return;
    }
    $y->run();
}
";
    let fa = php(src);
    let foo = Some(InferredType::ClassName("Lib\\Foo".into()));
    assert_eq!(fa.inferred_type_via_bag("x", at(src, "$x->run", 0)), foo, "the arm it enters");
    assert_eq!(fa.inferred_type_via_bag("x", at(src, "$x->other", 0)), None, "a failed test proves nothing");
    assert_eq!(fa.inferred_type_via_bag("x", at(src, "$x->tail", 0)), None, "nothing after the `if`");
    assert_eq!(fa.inferred_type_via_bag("y", at(src, "$y->run", 0)), foo, "the rest of the block after an exit");
    assert_eq!(fa.inferred_type_via_bag("y", at(src, "return", 0)), None, "not the exit's own arm");
}

/// A null test beside an `instanceof` of a child leaves the child: the null
/// test keeps the declared `A`, and an `A` that is a `B` is a `B`.
#[cfg(feature = "php")]
#[test]
fn a_null_test_beside_an_instanceof_keeps_the_child() {
    let read = |body: &str| {
        let src = format!("<?php\nclass A {{}}\nclass B extends A {{}}\nfunction f(?A $x) {{\n    {body}\n}}\n");
        php(&src).inferred_type_via_bag("x", at(&src, "run(", 0)).as_ref().map(crate::model::file_analysis::format_inferred_type)
    };
    assert_eq!(read("if ($x !== null && $x instanceof B) { run($x); }").as_deref(), Some("B"));
    assert_eq!(read("if ($x === null || !($x instanceof B)) { return; } run($x);").as_deref(), Some("B"));
}

/// Two `instanceof` tests prove an object of both, and so does one on a
/// parameter declared as the other: a call runs in whichever has the method.
#[cfg(feature = "php")]
#[test]
fn two_instanceof_tests_prove_both_classes() {
    let read = |signature: &str, test: &str| {
        let src = format!(
            "<?php\ninterface R {{ public function readIt(): int; }}\ninterface W {{ public function writeIt(): string; }}\nfunction f({signature}) {{\n    if ({test}) {{\n        $a = $x->readIt();\n        $b = $x->writeIt();\n        run($x, $a, $b);\n    }}\n}}\n"
        );
        let fa = php(&src);
        ["x", "a", "b"].map(|v| {
            fa.inferred_type_via_bag(v, at(&src, "run(", 0)).as_ref().map(crate::model::file_analysis::format_inferred_type).unwrap_or_default()
        })
    };
    assert_eq!(read("$x", "$x instanceof R && $x instanceof W"), ["R&W", "Numeric", "String"]);
    assert_eq!(read("R $x", "$x instanceof W"), ["R&W", "Numeric", "String"]);
}

/// `is_string($x)` and its kin keep what may have passed where the test
/// holds, and drop what surely would have where it fails.
#[cfg(feature = "php")]
#[test]
fn a_test_of_a_values_kind_filters_what_it_may_be() {
    let read = |doc: &str, body: &str| {
        let src = format!("<?php\nclass Dog {{}}\n/** @param {doc} $x */\nfunction f($x) {{\n    {body}\n}}\n");
        php(&src).inferred_type_via_bag("x", at(&src, "run(", 0)).as_ref().map(crate::model::file_analysis::format_inferred_type).unwrap_or_default()
    };
    let held = |doc: &str, test: &str| read(doc, &format!("if ({test}($x)) {{ run($x); }}"));
    let failed = |doc: &str, test: &str| read(doc, &format!("if ({test}($x)) {{ return; }} run($x);"));
    let any = "array<string, Dog>|string|null";
    assert_eq!([held(any, "is_array"), held(any, "is_string"), held(any, "is_scalar")], ["HashRef", "String", "String"]);
    assert_eq!([failed(any, "is_array"), failed(any, "is_string")], ["Maybe<String>", "Maybe<HashRef>"], "null fails every one");
    assert_eq!([held("Dog|int", "is_int"), held("Dog|int", "is_object")], ["Numeric", "Dog"]);
    assert_eq!(failed("Dog|int", "is_int"), "Numeric|Dog", "`is_int` fails on a float");
    assert_eq!(failed("bool|int", "is_bool"), "Numeric");
    assert_eq!([held("?string", "is_numeric"), failed("?string", "is_numeric")], ["String", "Maybe<String>"], "some strings are numeric");
    assert_eq!([held("Dog|string", "is_string"), failed("Dog|string", "is_string")], ["String|Dog", "Dog"], "a class type is its name too");
    assert_eq!([held("callable", "is_string"), held("callable|int", "is_callable")], ["CodeRef", "CodeRef"], "a callable may be a name");
}

/// A value nothing types is of the one kind the test holds of, and where a
/// test holds of several it says nothing of it.
#[cfg(feature = "php")]
#[test]
fn a_test_of_an_untyped_values_kind_types_it() {
    let read = |body: &str| {
        let src = format!("<?php\nfunction f($x) {{\n    {body}\n}}\n");
        php(&src).inferred_type_via_bag("x", at(&src, "run(", 0)).as_ref().map(crate::model::file_analysis::format_inferred_type).unwrap_or_default()
    };
    let held = |test: &str| read(&format!("if ({test}($x)) {{ run($x); }}"));
    assert_eq!(
        ["is_string", "\\is_array", "is_float", "is_bool", "is_numeric", "is_callable", "is_object"].map(held),
        ["String", "HashRef", "Numeric", "Bool", "", "", ""]
    );
    assert_eq!(read("if (is_string($x)) { return; } run($x);"), "unknown");
    assert_eq!(read("assert(is_string($x)); run($x);"), "String");
    assert_eq!(read("if (is_string($x) && $x !== '') { run($x); }"), "String");
    assert_eq!(read("if (is_string($x)) { $x = [1]; run($x); }"), "Sequence<Numeric>", "a write ends it");
}

/// A test of an assignment tests what it wrote, and each later clause of an
/// `if` starts from the last test that ran, with what that test wrote.
#[cfg(feature = "php")]
#[test]
fn a_test_that_assigns_proves_what_it_wrote() {
    let read = |body: &str| {
        let src = format!(
            "<?php\nclass Foo {{}}\nclass Bar {{}}\nfunction nx(): ?Foo {{ return r() ? new Foo() : null; }}\nfunction f() {{\n    $x = new Bar();\n    {body}\n}}\n"
        );
        php(&src).inferred_type_via_bag("x", at(&src, "$x->run", 0)).as_ref().map(crate::model::file_analysis::format_inferred_type)
    };
    for body in [
        "if ($x = nx()) { $x->run(); }",
        "if (!$x = nx()) { return; } $x->run();",
        "if (($x = nx()) === null) { return; } $x->run();",
        "if (null !== ($x = nx())) { $x->run(); }",
        "if (is_null($x = nx())) { return; } $x->run();",
        "if (r() && $x = nx()) { $x->run(); }",
        "if (r() || !($x = nx())) { return; } $x->run();",
        "$x = nx(); if (!$x || !($x = nx())) { return; } $x->run();",
        "if (r()) { } elseif (!($x = nx())) { } else { $x->run(); }",
        "for (; r() && ($x = new Foo()); r()) { $x->run(); }",
    ] {
        assert_eq!(read(body).as_deref(), Some("Foo"), "{body}");
    }
    assert_eq!(read("if (r()) { } elseif ($x = null) { } elseif (r()) { } else { $x->run(); }").as_deref(), Some("Undef"));
    assert_eq!(read("if (r() && ($x = new Foo())) { } else if (r()) { $x = null; } else { $x->run(); }").as_deref(), Some("Bar|Foo"));
}

/// A write that runs after a test, in the rest of its condition, leaves a
/// value the test never saw.
#[cfg(feature = "php")]
#[test]
fn a_write_after_a_test_ends_what_it_proved() {
    let read = |body: &str, var: &str| {
        let src = format!("<?php\nclass Foo {{}}\nclass Bar {{}}\nfunction f($x, $y) {{\n    {body}\n}}\n");
        php(&src).inferred_type_via_bag(var, at(&src, "$x->run", 0))
    };
    let class = |c: &str| Some(InferredType::ClassName(c.into()));
    assert_eq!(read("if ($x instanceof Foo && ($x = new Bar())) { $x->run(); }", "x"), Some(InferredType::ClassName(ObjectOf::exactly("Bar"))));
    assert_eq!(read("while ((($y && ($x = new Bar())))) { $x->run(); }", "x"), Some(InferredType::ClassName(ObjectOf::exactly("Bar"))), "parentheses change nothing");
    assert_eq!(read("if ($x instanceof Foo && ($x = new Bar())) { } else { return; } $x->run();", "x"), Some(InferredType::ClassName(ObjectOf::exactly("Bar"))));
    assert_eq!(read("if (($x = $y) && $x instanceof Foo) { $x->run(); }", "x"), class("Foo"));
    assert_eq!(read("if ($x instanceof Foo && ($y = 1)) { $x->run(); }", "x"), class("Foo"));
}

/// A test in a chain holds over every operand still tried where it went its
/// way, up to a write; two tests of one variable that each state a class both
/// stand. Where one operand of several may have gone the other way, none is known.
#[cfg(feature = "php")]
#[test]
fn a_test_holds_over_the_rest_of_its_condition() {
    let read = |cond: &str| {
        let src = format!("<?php\nclass Foo {{}}\nclass Bar {{}}\nfunction f($x, $y) {{\n    if ({cond}) {{ g(); }}\n}}\n");
        php(&src).inferred_type_via_bag("x", at(&src, "$x->run", 0))
    };
    let class = |c: &str| Some(InferredType::ClassName(c.into()));
    let shown = |cond: &str| read(cond).as_ref().map(crate::model::file_analysis::format_inferred_type).unwrap_or_default();
    assert_eq!(read("$x instanceof Foo && r() && r() && $x->run()"), class("Foo"));
    assert_eq!(read("!($x instanceof Foo) || r() || r() || $x->run()"), class("Foo"));
    assert_eq!(read("!(!($x instanceof Foo) || r()) && r() && $x->run()"), class("Foo"), "one chain through the `!`");
    assert_eq!(read("$x instanceof Foo && !(r() || $x->run())"), class("Foo"));
    assert_eq!(read("$x instanceof Foo && $x instanceof Foo && $x->run()"), class("Foo"));
    assert_eq!(shown("$x instanceof Foo && $x instanceof Bar && r() && $x->run()"), "Bar&Foo");
    assert_eq!(shown("$x instanceof Foo && $x instanceof Bar && r() && $x instanceof Baz && $x->run()"), "Bar&Baz&Foo");
    assert_eq!(read("$x instanceof Foo && ($x = r()) && $x instanceof Bar && $x->run()"), class("Bar"));
    assert_eq!(read("$x instanceof Foo && ($x = new Bar()) && r() && $x->run()"), Some(InferredType::ClassName(ObjectOf::exactly("Bar"))));
    assert_eq!(read("($x instanceof Foo && r()) || r() || $x->run()"), None, "either operand may have failed");
    assert_eq!(read("($x instanceof Foo || r()) && r() && $x->run()"), None, "either operand may have held");
}

/// What a test proves is stated once over the operands after it, and once
/// over the body, however many operands there are.
#[cfg(feature = "php")]
#[test]
fn a_test_of_a_chain_is_stated_once_for_the_rest_of_it() {
    use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
    let line = "    if ($a instanceof Foo && $b instanceof Foo && $c->f instanceof Foo && r()) { g(); }";
    let fa = php(&format!("<?php\nclass Foo {{}}\nfunction f($a, $b, $c) {{\n{line}\n}}\n"));
    let stated: Vec<&str> = fa
        .witnesses
        .all()
        .iter()
        .filter(|w| matches!(w.attachment, WitnessAttachment::Place(_)) && matches!(w.payload, WitnessPayload::Proof(_)))
        .map(|w| &line[w.span.start.column..w.span.end.column])
        .collect();
    let body = "{ g(); }";
    let mut expected = vec![
        "$b instanceof Foo && $c->f instanceof Foo && r()", body,
        "$c->f instanceof Foo && r()", body,
        "r()", body,
    ];
    let mut stated = stated;
    stated.sort_unstable();
    expected.sort_unstable();
    assert_eq!(stated, expected);
}

/// A read of one field of a PHP object says nothing of its other fields; a
/// call on the object may say something of each.
#[cfg(feature = "php")]
#[test]
fn a_read_of_one_field_mentions_no_other() {
    use crate::model::file_analysis::{Binding, Mentions, PathStep, Place};
    let src = "<?php\nfunction f($x) {\n    $x->a;\n    $x->b;\n    $x->go();\n}\n";
    let fa = php(src);
    let x = fa.symbols().iter().find(|s| s.kind == SymKind::Variable && s.name == "x").unwrap().id;
    let place = Place { root: Binding::Lexical(x), path: vec![PathStep::Member("a".into())] };
    let mentions = Mentions::new(fa.refs().every(), fa.witnesses.all().iter(), []);
    let touches = mentions.of(&place, Some("x"), []);
    let on = |row: usize| touches.first_in(Point::new(row, 0), Point::new(row, 80)).is_some();
    assert_eq!((on(2), on(3), on(4)), (true, false, true));
}

/// An `if` with no later clause whose body leaves the block leaves the
/// rest of the block to run where its condition fails: `die` in either
/// spelling, `exit`, and an exit after work or a comment, or before more
/// work, and so does an `else` that falls through. A body that may fall
/// through, or a chain whose other clause falls through too, says nothing
/// past the `if`.
#[cfg(feature = "php")]
#[test]
fn an_if_whose_body_ends_in_an_exit_narrows_the_rest_of_the_block() {
    let foo = Some(InferredType::ClassName("Lib\\Foo".into()));
    let exits = [
        ("die(\"x\");", "die()"),
        ("{ die; }", "a bare die"),
        ("{ exit; }", "exit"),
        ("exit(1);", "exit()"),
        ("{\n        // why\n        return;\n    }", "a comment before the exit"),
        ("{ log_it(); return; }", "work, then the exit"),
        ("{ if ($z) { log_it(); } throw new \\Exception(); }", "a nested block, then the exit"),
        ("{ return; log_it(); }", "an exit that is not the last statement"),
        ("{ return; } else { log_it(); }", "an else clause that falls through"),
        ("{ return; } elseif ($z) { log_it(); }", "an elseif clause: both ways out of it failed the test"),
    ];
    for (body, why) in exits {
        let src = format!("<?php\nnamespace App;\nuse Lib\\Foo;\nfunction f($y, $z) {{\n    if (!$y instanceof Foo) {body}\n    $y->run();\n}}\n");
        let fa = php(&src);
        assert_eq!(fa.inferred_type_via_bag("y", at(&src, "$y->run", 0)), foo, "{why}");
    }
    let falls_through = [
        ("{ log_it(); }", "no exit"),
        ("{ if ($z) { return; } }", "an exit only in a nested block"),
        ("{ diet(); }", "a call that is not die"),
    ];
    for (body, why) in falls_through {
        let src = format!("<?php\nnamespace App;\nuse Lib\\Foo;\nfunction f($y, $z) {{\n    if (!$y instanceof Foo) {body}\n    $y->run();\n}}\n");
        let fa = php(&src);
        assert_eq!(fa.inferred_type_via_bag("y", at(&src, "$y->run", 0)), None, "{why}");
    }
}

/// After a chain whose one arm falls through, the rest of the block runs
/// where that arm does: the then-arm where its condition holds, a later
/// clause where its own holds and every earlier one failed, and a missing
/// `else` where every condition failed. Every arm leaving, or two falling
/// through, narrows nothing after; a loop's body is left by `break` to what
/// follows the loop.
#[cfg(feature = "php")]
#[test]
fn the_one_arm_a_chain_falls_through_narrows_the_rest_of_the_block() {
    let foo = Some(InferredType::ClassName("Lib\\Foo".into()));
    let src_of = |chain: &str| {
        format!("<?php\nnamespace App;\nuse Lib\\Foo;\nfunction f($y, $z) {{\n    {chain}\n    $y->run();\n}}\n")
    };
    let narrows = [
        ("if (!$y instanceof Foo) { return; log_it(); }", "an exit not in last position"),
        ("if ($y instanceof Foo) { log_it(); } else { return; }", "an else-arm exit"),
        ("if ($y instanceof Foo) { log_it(); } else return;", "a braceless else-arm exit"),
        ("if (!$y instanceof Foo) { return; } elseif ($z) { die(); } else { log_it(); }", "only the else falls"),
        ("if ($z) { return; } elseif ($y instanceof Foo) { log_it(); } else { exit; }", "only the elseif falls"),
        ("if ($y instanceof Foo) { log_it(); } elseif ($z) { return; } else { throw new \\Exception(); }", "only the then falls"),
        ("if (!$y instanceof Foo) { return; } elseif ($z) { return; }", "a missing else, every condition failed"),
        ("if (!$y instanceof Foo) { if ($z) { return; } else { die; } }", "a nested chain whose every arm leaves"),
        ("if (!$y instanceof Foo) {\n        return; // why\n    }", "a comment after the exit"),
        ("if (!$y instanceof Foo):\n        return;\n    endif;", "a colon block"),
    ];
    for (chain, why) in narrows {
        let src = src_of(chain);
        assert_eq!(php(&src).inferred_type_via_bag("y", at(&src, "$y->run", 0)), foo, "{why}");
    }
    let nothing = [
        ("if ($y instanceof Foo) { return; } else { die; }", "every arm leaves"),
        ("if ($y instanceof Foo) { log_it(); } elseif ($z) { log_it(); } else { return; }", "two arms fall through"),
        ("while (!$y instanceof Foo) { break; }", "a loop left by break"),
        ("if (!$y instanceof Foo) while ($z) return;", "a loop's body is no statement of the arm"),
    ];
    for (chain, why) in nothing {
        let src = src_of(chain);
        assert_eq!(php(&src).inferred_type_via_bag("y", at(&src, "$y->run", 0)), None, "{why}");
    }
}

/// A bare block leaves where its statements do; a loop is left where a
/// test fails, and where a `break` aimed at it leaves it.
#[cfg(feature = "php")]
#[test]
fn a_bare_block_and_a_loop_that_always_leaves_narrow_the_rest_of_the_block() {
    let foo = Some(InferredType::ClassName("Lib\\Foo".into()));
    let src_of = |chain: &str| {
        format!("<?php\nnamespace App;\nuse Lib\\Foo;\nfunction f($y, $z) {{\n    {chain}\n    $y->run();\n}}\n")
    };
    let narrows = [
        ("if (!$y instanceof Foo) { log_it(); { return; } }", "a bare block that returns"),
        ("if ($y instanceof Foo) { log_it(); } else { { { die(); } } }", "nested bare blocks in an else"),
        ("while (!$y instanceof Foo) { return; }", "a loop whose body returns"),
        ("while (!$y instanceof Foo) { log_it(); throw new \\Exception(); }", "a loop whose body throws"),
        ("while (!$y instanceof Foo) { if ($z) { return; } else { exit; } }", "a loop body chain whose every arm leaves"),
        ("while (!$y instanceof Foo) { log_it(); }", "a loop body that falls through tests again"),
        ("while (!$y instanceof Foo) { if ($z) { continue; } return; }", "a continue goes back to the test"),
        ("while (!$y instanceof Foo) { foreach ($z as $w) { break; } return; }", "a break an inner loop owns"),
    ];
    for (chain, why) in narrows {
        let src = src_of(chain);
        assert_eq!(php(&src).inferred_type_via_bag("y", at(&src, "$y->run", 0)), foo, "{why}");
    }
    let nothing = [
        ("if (!$y instanceof Foo) { { log_it(); } }", "a bare block that falls through"),
        ("while (!$y instanceof Foo) { if ($z) { break; } return; }", "a break before the exit"),
    ];
    for (chain, why) in nothing {
        let src = src_of(chain);
        assert_eq!(php(&src).inferred_type_via_bag("y", at(&src, "$y->run", 0)), None, "{why}");
    }
}

/// A short-circuit written as a statement is a chain of its own: where its
/// right side leaves (`throw`, `die`, `exit`), the rest of the block runs
/// where that side never ran. One whose right side may fall through, or
/// whose left proves nothing on its own, narrows nothing after.
#[cfg(feature = "php")]
#[test]
fn a_statement_short_circuit_that_leaves_narrows_the_rest_of_the_block() {
    let foo = Some(InferredType::ClassName("Lib\\Foo".into()));
    let src_of = |stmt: &str| {
        format!("<?php\nnamespace App;\nuse Lib\\Foo;\nfunction f($y, $z) {{\n    {stmt}\n    $y->run();\n}}\n")
    };
    let narrows = [
        ("$y instanceof Foo || throw new \\Exception();", "|| throw"),
        ("$y instanceof Foo or die('no');", "or die()"),
        ("$y instanceof Foo or die;", "or bare die"),
        ("$y instanceof Foo or exit(1);", "or exit()"),
        ("!$y instanceof Foo && throw new \\Exception();", "&& throw"),
        ("!$y instanceof Foo and die;", "and die"),
        ("($y instanceof Foo) || throw new \\Exception();", "a parenthesised condition"),
        ("if ($z) { return; } else $y instanceof Foo || throw new \\Exception();", "an else arm's short-circuit"),
    ];
    for (stmt, why) in narrows {
        let src = src_of(stmt);
        assert_eq!(php(&src).inferred_type_via_bag("y", at(&src, "$y->run", 0)), foo, "{why}");
    }
    let nothing = [
        ("$y instanceof Foo || log_it();", "a right side that falls through"),
        ("$y instanceof Foo && throw new \\Exception();", "a failed instanceof proves nothing"),
        ("$z || $y instanceof Foo || throw new \\Exception();", "a disjunction proves neither side"),
    ];
    for (stmt, why) in nothing {
        let src = src_of(stmt);
        assert_eq!(php(&src).inferred_type_via_bag("y", at(&src, "$y->run", 0)), None, "{why}");
    }
}

/// A property of `$this` is a place of the method's object: a guard on
/// it narrows the member's receiver for dispatch, in the arm and after an
/// early exit, until something may change it.
#[cfg(feature = "php")]
#[test]
fn instanceof_narrows_a_property_of_this_for_dispatch() {
    let src = "<?php
class Base { public function run() {} }
class Foo extends Base { public function run() {} }
class Holder {
    private Base $b;
    public function f() {
        if ($this->b instanceof Foo) {
            $this->b->run();
        }
        $this->b->run();
    }
    public function g() {
        if (!($this->b instanceof Foo)) throw new \\Exception();
        $this->b->run();
        $this->b = new Base();
        $this->b->run();
    }
}
";
    let fa = php(src);
    let class = |c: &str| Some(c.to_string());
    assert_eq!(
        dispatch_rows(&fa, "run"),
        [(7, class("Foo")), (9, class("Base")), (13, class("Foo")), (15, class("Base"))]
    );
}

/// A tested property read as a value, stored or passed on, is what the test
/// left of it until something may write it.
#[cfg(feature = "php")]
#[test]
fn a_tested_property_reads_as_what_the_test_left() {
    let ws = Workspace::new(&[(
        "/w/C.php",
        "<?php
class Dog { public ?Dog $kid; }
class Cat {}
class C {
    public ?Dog $dog; public $any; /** @var string|Dog[] */ public $mix;
    function m(Dog $o, $c) {
if ($this->dog !== null) {
$it = $this->dog;
$this->m($o, $c);
$it = $this->dog;
}
if (!$o->kid) { return; }
$it = $o->kid;
if (is_array($this->mix)) {
$it = $this->mix;
} else {
$it = $this->mix;
}
if ($this->any instanceof Dog && $c) {
$it = $this->any;
$this->any = 5;
$it = $this->any;
}
    }
}
",
    )]);
    assert_eq!(ws.held("/w/C.php"), ["Dog", "Dog|null", "Dog", "array<int|float|string|…, Dog|…>", "string", "Dog", "int|float|…"]);
}

/// A loop that writes the property reaches the reads before the write on its
/// next pass, so what a test ahead of the loop proved ends where it starts.
#[cfg(feature = "php")]
#[test]
fn a_loop_that_writes_a_tested_property_ends_the_proof() {
    let ws = Workspace::new(&[(
        "/w/C.php",
        "<?php
class Dog {}
class Cat {}
class C {
    public Dog|Cat $pet;
    function m($c) {
if (!$this->pet instanceof Dog) { return; }
$it = $this->pet;
while ($c) {
$it = $this->pet;
$this->pet = new Cat;
}
    }
    function n($c) {
if (!$this->pet instanceof Dog) { return; }
while ($c) {
$it = $this->pet;
}
    }
}
",
    )]);
    assert_eq!(ws.held("/w/C.php"), ["Dog", "Cat|Dog", "Dog"]);
}

/// `isset`, `!== null`, `=== null` and `is_null` decide whether the
/// subject holds a value: where it holds none, it is the null value.
#[cfg(feature = "php")]
#[test]
fn a_failed_isset_or_a_passing_null_test_is_the_null_value() {
    let src = "<?php
class Cache {
    private ?array $items;
    public function f($a, $b, $c, $d, $e) {
        if (!isset($this->items)) {
            $first = 1;
        }
        if (isset($a)) {
            $one = 1;
        } else {
            $two = 2;
        }
        if ($b === null) { $three = 3; }
        if (null !== $c) { $four = 4; } else { $five = 5; }
        $z = is_null($d) ? 6 : 7;
        if (!isset($e, $a)) { $eight = 8; }
    }
}
";
    let fa = php(src);
    let method = fa.symbols().iter().find(|s| s.name == "f" && s.kind == SymKind::Method).unwrap().id;
    let items = crate::model::file_analysis::Place {
        root: crate::model::file_analysis::Binding::Receiver(method),
        path: vec![crate::model::file_analysis::PathStep::Member("items".into())],
    };
    let undef = Some(InferredType::Undef);
    assert_eq!(fa.place_type_at(&items, crate::model::witnesses::ReadPoint::position(at(src, "$first", 0)), None), undef, "a property not set");
    let var = |name, needle| fa.inferred_type_via_bag(name, at(src, needle, 0));
    assert_eq!(var("a", "$one"), None, "a passing isset strips nothing yet");
    assert_eq!(var("a", "$two"), undef);
    assert_eq!(var("b", "$three"), undef);
    assert_eq!(var("c", "$four"), None);
    assert_eq!(var("c", "$five"), undef);
    assert_eq!(var("d", "6 :"), undef);
    assert_eq!(var("d", "7;"), None);
    assert_eq!(var("e", "$eight"), None, "a multi-argument isset is no atom");
}

/// A condition decides its atoms through its connectives: `&&` holding
/// and `||` failing fix every side, a negation flips it, and an atom that
/// is only an argument of the condition is none of it.
#[cfg(feature = "php")]
#[test]
fn connectives_decide_the_atoms_they_hold() {
    let src = "<?php
function f($a, $b) {
    if ($a instanceof Foo && $b instanceof Bar) { $both = 1; }
    if (!$a instanceof Foo || !($b instanceof Bar)) { $either = 1; } else { $neither = 1; }
    if ($a instanceof Foo || $b instanceof Bar) { $some = 1; }
    if (!($a === null)) { $set = 1; } elseif ($b) { $later = 1; } else { $last = 1; }
    if (check($a instanceof Foo)) { $arg = 1; }
    $a instanceof Foo and $a->run();
    $y = is_null($b) || $b->run();
}
";
    let fa = php(src);
    let var = |name, needle| fa.inferred_type_via_bag(name, at(src, needle, 0));
    let class = |c: &str| Some(InferredType::ClassName(c.into()));
    let undef = Some(InferredType::Undef);
    assert_eq!((var("a", "$both"), var("b", "$both")), (class("Foo"), class("Bar")));
    assert_eq!((var("a", "$either"), var("b", "$either")), (None, None));
    assert_eq!((var("a", "$neither"), var("b", "$neither")), (class("Foo"), class("Bar")));
    assert_eq!((var("a", "$some"), var("b", "$some")), (None, None));
    assert_eq!(var("a", "$set"), None);
    assert_eq!(var("a", "$later"), undef, "every later clause of the chain");
    assert_eq!(var("a", "$last"), undef);
    assert_eq!(var("a", "$arg"), None);
    assert_eq!(var("a", "$a->run"), class("Foo"), "the right of `and`");
    assert_eq!(var("b", "$b->run"), None, "the right of `||` holds the failed test: set");
}

/// A property of a local is a place of that local, as one of `$this` is
/// of the method's object: a guard on it narrows the member's receiver
/// for dispatch, in the arm and after an early exit, until a write of the
/// property or of the local, or the local handed on whole, may change it.
#[cfg(feature = "php")]
#[test]
fn instanceof_narrows_a_property_of_a_local_for_dispatch() {
    let src = "<?php
class Base { public function run() {} }
class Foo extends Base { public function run() {} }
class Holder { public Base $b; }
function f(Holder $h) {
    if ($h->b instanceof Foo) {
        $h->b->run();
    }
    $h->b->run();
    if (!($h->b instanceof Foo)) return;
    $h->b->run();
    $h = new Holder();
    $h->b->run();
}
function g(Holder $h) {
    if ($h->b instanceof Foo) {
        $h->b->run();
        $h->b = new Base();
        $h->b->run();
    }
    if ($h->b instanceof Foo) {
        touch($h);
        $h->b->run();
    }
}
";
    let fa = php(src);
    let class = |c: &str| Some(c.to_string());
    assert_eq!(
        dispatch_rows(&fa, "run"),
        [
            (6, class("Foo")),
            (8, class("Base")),
            (10, class("Foo")),
            (12, class("Base")),
            (16, class("Foo")),
            (18, class("Base")),
            (22, class("Base")),
        ]
    );
}

/// `isset` and the null tests decide whether a local's property holds a
/// value, as they do a property of `$this`.
#[cfg(feature = "php")]
#[test]
fn a_null_test_on_a_property_of_a_local_is_the_null_value() {
    let src = "<?php
class Cache { public ?array $items; }
function g(Cache $c) {
    if (!isset($c->items)) { $first = 1; }
    if ($c->items === null) { $second = 1; }
    if ($c->items !== null) { $third = 1; } else { $fourth = 1; }
    if (is_null($c->items)) { $fifth = 1; }
    $last = 1;
}
";
    let fa = php(src);
    let c = fa.symbols().iter().find(|s| s.name == "c" && s.kind == SymKind::Variable).unwrap().id;
    let items = crate::model::file_analysis::Place {
        root: crate::model::file_analysis::Binding::Lexical(c),
        path: vec![crate::model::file_analysis::PathStep::Member("items".into())],
    };
    let ty = |needle| fa.place_type_at(&items, crate::model::witnesses::ReadPoint::position(at(src, needle, 0)), None);
    let undef = Some(InferredType::Undef);
    assert_eq!(ty("$first"), undef, "a property not set");
    assert_eq!(ty("$second"), undef);
    assert_eq!(ty("$third"), Some(InferredType::HashRef), "a passing test leaves the declared array");
    assert_eq!(ty("$fourth"), undef);
    assert_eq!(ty("$fifth"), undef);
    assert_eq!(ty("$last"), None, "nothing after the `if`");
}

/// A passing `isset`, `!== null` or `!is_null`, and a failed `=== null`,
/// leave the subject what it held coming in without its null: a nullable
/// local, parameter or property is its class there, a nullable union its
/// other arms. Outside the test, and on a subject that was never nullable,
/// nothing changes.
#[cfg(feature = "php")]
#[test]
fn a_passing_null_test_strips_the_null() {
    let src = "<?php
class Foo { public function run() {} }
class A { public function run() {} }
class B { public function run() {} }
function maybe(): ?Foo { return null; }
class Holder {
    public ?Foo $p;
    public function m(?Foo $w, Foo $plain, A|B|null $u) {
        $v = maybe();
        if (isset($w)) { $w->run(); }
        $w->run();
        if ($v !== null) { $v->run(); }
        if ($this->p === null) { $x = 1; } else { $this->p->run(); }
        if (!is_null($this->p)) { $this->p->run(); }
        $this->p->run();
        if (isset($plain)) { $plain->run(); }
        if ($u !== null) { $u->run(); }
        $u->run();
    }
}
function g(Holder $h) {
    if (isset($h->p)) { $h->p->run(); }
    $h->p->run();
}
";
    let fa = php(src);
    let mut rows: Vec<(usize, Option<InferredType>)> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "run" && matches!(r.kind, crate::model::file_analysis::RefKind::MethodCall { .. }))
        .map(|r| (r.span.start.row, fa.method_call_invocant_type(r, None)))
        .collect();
    rows.sort_by_key(|(row, _)| *row);
    let foo = || Some(InferredType::ClassName("Foo".into()));
    let nullable = |t: Option<InferredType>| t.map(|t| InferredType::Optional(Box::new(t)));
    let ab = || crate::model::file_analysis::join_all(
        &[InferredType::ClassName("A".into()), InferredType::ClassName("B".into())],
        &crate::model::file_analysis::LatticeRules::default(),
    );
    assert_eq!(
        rows,
        [
            (9, foo()),
            (10, nullable(foo())),
            (11, foo()),
            (12, foo()),
            (13, foo()),
            (14, nullable(foo())),
            (15, foo()),
            (16, ab()),
            (17, nullable(ab())),
            (21, foo()),
            (22, nullable(foo())),
        ]
    );
    // The variable itself, as hover reads it.
    assert_eq!(fa.inferred_type_via_bag("w", at(src, "$w->run(); }", 0)), foo());
    assert_eq!(fa.inferred_type_via_bag("w", at(src, "$w->run();\n", 0)), nullable(foo()));
}

/// `self`, `static` and `parent` on the right of `instanceof` name a class
/// by where the guard is written: the class around it, the class around it
/// again (the class the call is made on is that class or one beneath it),
/// and the class it extends. Each is an identity, never respelled through
/// the use-map. Outside a class they name none.
#[cfg(feature = "php")]
#[test]
fn instanceof_self_static_and_parent_narrow_to_the_class_they_name() {
    let src = "<?php
namespace App;
class Base { public function run() {} }
class Mid extends Base {
    private Base $b;
    public function f($x, $y, $z) {
        if ($x instanceof self) { $x->run(); }
        if ($y instanceof static) { $y->run(); }
        if ($z instanceof parent) { $z->run(); }
        if ($this->b instanceof self) { $this->b->run(); }
    }
}
function loose($w) {
    if ($w instanceof self) { $w->run(); }
}
";
    let fa = php(src);
    let var = |name, needle| fa.inferred_type_via_bag(name, at(src, needle, 0));
    let class = |c: &str| Some(InferredType::ClassName(c.into()));
    assert_eq!(var("x", "$x->run"), class("App\\Mid"));
    assert_eq!(var("y", "$y->run"), class("App\\Mid"));
    assert_eq!(var("z", "$z->run"), class("App\\Base"));
    assert_eq!(var("w", "$w->run"), None);
    let dispatch: Vec<_> = dispatch_rows(&fa, "run").into_iter().filter(|(row, _)| *row == 9).collect();
    assert_eq!(dispatch, [(9, Some("App\\Mid".to_string()))]);
}

/// A local's reference and its rename sit on its name, after the `$`,
/// however its properties are read and guarded.
#[cfg(feature = "php")]
#[test]
fn a_local_read_through_its_properties_is_referenced_by_its_name() {
    use crate::model::file_analysis::RefKind;
    let src = "<?php
function f(Holder $h) {
    if ($h->b instanceof Foo) { $h->b->run(); }
    $h = new Holder();
    return $h;
}
";
    let fa = php(src);
    let mut vars: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::Variable))
        .map(|r| (r.span.start.row, r.span.start.column, r.span.end.column))
        .collect();
    vars.sort();
    assert_eq!(vars, [(1, 19, 20), (2, 9, 10), (2, 33, 34), (3, 5, 6), (4, 12, 13)]);
    let ws = Workspace::new(&[("locals.php", src)]);
    assert_eq!(
        ws.renames("locals.php", "$h)", 1),
        [
            site("locals.php", 1, 19),
            site("locals.php", 2, 9),
            site("locals.php", 2, 33),
            site("locals.php", 3, 5),
            site("locals.php", 4, 12),
        ]
    );
}

/// A write a guard proves lands where the member holds nothing is a lazy
/// init, as `??=` is: `!isset`, `=== null` and the rest of a block after
/// an `isset` exit all say so. The write itself ends what the guard
/// proved, so a second write in the same arm is no init. A write from
/// outside the class is outside its set scope whatever guards it.
#[cfg(feature = "php")]
#[test]
fn a_write_where_a_guard_proves_the_member_unset_is_a_lazy_init() {
    use crate::model::file_analysis::MisplacedWriteKind::{AlreadySet, OutsideConstructor as InClass, OutsideFamily as Outside};
    let src = "<?php
class Lazy {
    public readonly array $a;
    public readonly ?array $b;
    public readonly array $c;
    public readonly array $d;
    public readonly array $e;
    public function get() {
        if (!isset($this->a)) { $this->a = []; }
        if ($this->b === null) {
            $this->b = [];
        }
        if (isset($this->c)) {
            return $this->c;
        }
        $this->c = [];
        if (!isset($this->d)) { $this->d = []; $this->d = [1]; }
        $this->e = [];
    }
}
function prime(Lazy $l) {
    if (!isset($l->a)) { $l->a = []; }
}
";
    let fa = php(src);
    let found: Vec<_> = fa
        .misplaced_member_writes(None)
        .into_iter()
        .map(|w| (w.span.start.row, w.member, w.kind))
        .collect();
    let at = |row: usize, member: &str, kind| (row, member.to_string(), kind);
    // `$this->d = [1]` follows `$this->d = []`, which surely set it.
    assert_eq!(found, [at(16, "d", AlreadySet), at(17, "e", InClass), at(21, "a", Outside)]);
}

const SPACES: &str = "<?php
namespace App;

class Base {
    public static $shared = 1;
}

class Card extends Base {
    const X = 1;
    public $X = 2;
    public static $count = 0;
    public function X() {}
    public function run(Card $c) {
        $a = Card::X;
        $b = $c->X;
        $d = $c->X();
        $e = self::X;
        $f = Card::$count;
        $g = $c->count;
        $h = Card::$X;
        $i = static::$shared;
    }
}
";

/// `Card::X`, `$c->X` and `$c->X()` reach the constant, the property and
/// the method of one name, each in its own namespace.
#[cfg(feature = "php")]
#[test]
fn a_constant_property_and_method_of_one_name_are_three_members() {
    let ws = Workspace::new(&[("spaces.php", SPACES)]);
    assert_eq!(ws.defs("spaces.php", "Card::X;", 6), [site("spaces.php", 8, 10)]);
    assert_eq!(ws.defs("spaces.php", "self::X;", 6), [site("spaces.php", 8, 10)]);
    assert_eq!(ws.defs("spaces.php", "$c->X;", 4), [site("spaces.php", 9, 12)]);
    assert_eq!(ws.defs("spaces.php", "$c->X();", 4), [site("spaces.php", 11, 20)]);
}

/// A static property is read through `::`; `->` finds it only as a
/// fallback, and that landing is illegal. An instance property read
/// through `::` is the mirror case. A static one inherited from a parent
/// resolves through `static::`.
#[cfg(feature = "php")]
#[test]
fn a_static_property_is_reached_through_its_own_side_and_illegally_through_the_other() {
    use crate::model::file_analysis::{MemberKind, MethodResolution, RefKind};
    let ws = Workspace::new(&[("spaces.php", SPACES)]);
    assert_eq!(ws.defs("spaces.php", "Card::$count", 7), [site("spaces.php", 10, 19)]);
    assert_eq!(ws.defs("spaces.php", "static::$shared", 9), [site("spaces.php", 4, 19)]);
    assert_eq!(ws.defs("spaces.php", "$c->count", 4), [site("spaces.php", 10, 19)], "a fallback still resolves");
    assert_eq!(ws.defs("spaces.php", "Card::$X", 7), [site("spaces.php", 9, 12)], "a fallback still resolves");
    let fa = php(SPACES);
    let illegal: Vec<(usize, &str)> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::FieldAccess { .. }))
        .filter_map(|r| {
            let want = MemberKind::of_ref(&r.kind)?;
            let Some(MethodResolution::Local { sym_id, .. }) = fa.resolve_member_in_ancestors("App\\Card", &r.target_name, None, want) else {
                return None;
            };
            want.reaches_illegally(fa.symbol(sym_id), fa.member_spaces()).then_some((r.span.start.row, r.target_name.as_str()))
        })
        .collect();
    assert_eq!(illegal, [(18, "count"), (19, "X")]);
}

const SCOPE_VALUES: &str = "<?php
class Thing { public function go(): int { return 1; } }
class Maker {
    const K = 1;
    public static Thing $inst;
    public Maker $next;
    public static function boot(): Maker { return new Maker(); }
    public static function make(): Thing { return new Thing(); }
}
class Other {
    const K = 2;
    public static int $inst;
    public static function make(): Other { return new Other(); }
}
function mk(): Maker { return new Maker(); }
$m = Maker::boot();
$m::make()->go('stored');
Maker::boot()::make()->go('static call');
mk()::make()->go('call');
(new Maker())::make()->go('new');
$m->next::make()->go('property');
$m->boot()::make()->go('method call');
$m::$inst->go('stored static');
mk()::$inst->go('call static');
mk()::K;
$m::K;
$k = Thing::class;
(new $k())->go('stored class');
(new (Thing::class)())->go('class');
$kinds = ['t' => Thing::class];
(new $kinds['t']())->go('element');
";

/// Any expression can stand before `::` or after `new`, and the class it
/// gives is the one looked in, whether or not a variable held it first.
#[cfg(feature = "php")]
#[test]
fn any_expression_can_stand_where_a_class_does() {
    let ws = Workspace::new(&[("scope.php", SCOPE_VALUES)]);
    let go = [site("scope.php", 1, 30)];
    for (line, col) in [
        ("$m::make()->go('stored')", 12),
        ("Maker::boot()::make()->go('static call')", 23),
        ("mk()::make()->go('call')", 14),
        ("(new Maker())::make()->go('new')", 23),
        ("$m->next::make()->go('property')", 18),
        ("$m->boot()::make()->go('method call')", 20),
        ("$m::$inst->go('stored static')", 11),
        ("mk()::$inst->go('call static')", 13),
        ("(new $k())->go('stored class')", 12),
        ("(new (Thing::class)())->go('class')", 24),
        ("(new $kinds['t']())->go('element')", 21),
    ] {
        assert_eq!(ws.defs("scope.php", line, col), go, "{line}");
    }
    let make = [site("scope.php", 7, 27)];
    assert_eq!(ws.defs("scope.php", "mk()::make()", 6), make);
    assert_eq!(ws.defs("scope.php", "Maker::boot()::make()", 15), make);
    let inst = [site("scope.php", 4, 25)];
    assert_eq!(ws.defs("scope.php", "$m::$inst", 5), inst);
    assert_eq!(ws.defs("scope.php", "mk()::$inst", 7), inst);
    let k = [site("scope.php", 3, 10)];
    assert_eq!(ws.defs("scope.php", "mk()::K;", 6), k);
    assert_eq!(ws.defs("scope.php", "$m::K;", 4), k);
}

const CHAINED_WRITES: &str = "<?php
class Db { public function go(): int { return 1; } }
class Repo {
    private $db;
    private $kept;
    public function __construct() { $this->db = $db = new Db; $this->kept = ($k = new Db); }
    public function run() {
        $this->db->go('member');
        $this->kept->go('parentheses');
    }
}
$a = $b = new Db();
$a->go('outer');
$b->go('inner');
($c = new Db())->go('receiver');
$list = ['k' => $z = new Db()];
$list['k']->go('element');
";

/// An assignment written where a value is read is the value it assigns.
#[cfg(feature = "php")]
#[test]
fn an_assignment_read_as_a_value_is_what_it_assigns() {
    let ws = Workspace::new(&[("writes.php", CHAINED_WRITES)]);
    let go = [site("writes.php", 1, 27)];
    for (line, col) in [
        ("$this->db->go('member')", 11),
        ("$this->kept->go('parentheses')", 13),
        ("$a->go('outer')", 4),
        ("$b->go('inner')", 4),
        ("($c = new Db())->go('receiver')", 17),
        ("$list['k']->go('element')", 12),
    ] {
        assert_eq!(ws.defs("writes.php", line, col), go, "{line}");
    }
}

const MEMBER_VALUES: &str = "<?php
class Widget {}
class Gadget {}
class Gizmo {}

class Box {
    const X = 1;
    public Widget $X;
    public static Gadget $S;
    public function X(): Gizmo {}
    public function run(Box $o) {
        $a = Box::X;
        $b = $o->X;
        $c = $o->X();
        $d = Box::$S;
        $e = $o->S;
        return;
    }
}
";

/// A member's value is keyed by its identity, owner + namespace + name, not
/// its spelling: the property `X` holds a Widget, its method returns a
/// Gizmo, the constant `X` holds the number it is declared with, and the
/// static `$S` holds its
/// Gadget whether reached legally or through the instance side.
#[cfg(feature = "php")]
#[test]
fn a_members_value_is_its_own_namespaces() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php(MEMBER_VALUES);
    let end = at(MEMBER_VALUES, "return;", 0);
    let ty = |v: &str| fa.inferred_type_via_bag(v, end);
    assert_eq!(ty("b"), Some(T::ClassName("Widget".into())), "the property");
    assert_eq!(ty("c"), Some(T::ClassName("Gizmo".into())), "the method's return");
    assert_eq!(ty("a"), Some(T::Numeric), "the constant holds what it is declared with");
    // A static property is the class's, set past whatever ran before.
    assert_eq!(ty("d"), Some(T::Open(Box::new(T::ClassName("Gadget".into())), Beside::Anything)), "the static property");
    assert_eq!(ty("e"), Some(T::Open(Box::new(T::ClassName("Gadget".into())), Beside::Anything)), "the static property, reached illegally");
}

const UNTYPED_LEGAL: &str = "<?php
class Gadget {}
class Base {
    public static Gadget $v;
}
class Card extends Base {
    public $v;
    public function run(Card $c) {
        $a = $c->v;
        return;
    }
}
";

/// The member a read reaches is the first namespace that HOLDS it, typed
/// or not: `$c->v` reaches the untyped property, so it reads `Unknown` and
/// the parent's static `$v` (an illegal reach from `->`) never answers in
/// its place.
#[cfg(feature = "php")]
#[test]
fn an_untyped_legal_member_is_still_the_one_a_read_reaches() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php(UNTYPED_LEGAL);
    assert_eq!(fa.inferred_type_via_bag("a", at(UNTYPED_LEGAL, "return;", 0)), Some(T::Unknown));
}

const UNTYPED_REDECLARED: &str = "<?php
class Gadget {}
class Base {
    protected Gadget $aliasOf;
}
class Alias extends Base {
    protected $aliasOf;
    public function run() {
        $a = $this->aliasOf;
        return;
    }
}
";

/// A child that redeclares a member without a type still has the member, but
/// its type is the nearest typed declaration's up the MRO in the same
/// namespace: the parent's `Gadget`.
#[cfg(feature = "php")]
#[test]
fn an_untyped_redeclaration_takes_the_parents_type() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php(UNTYPED_REDECLARED);
    assert_eq!(
        fa.inferred_type_via_bag("a", at(UNTYPED_REDECLARED, "return;", 0)),
        Some(T::ClassName("Gadget".into()))
    );
}

const LITERALS: &str = "<?php
class Conf {
    public $name = 'app';
    public $port = 8080;
    public function run() {
        $a = 1.5;
        $b = \"x{$a}\";
        $c = true;
        $d = $this->name;
        $e = $this->port;
        return;
    }
}
";

/// A literal is a value of its own kind, and an untyped property holds the
/// value it is initialized with.
#[cfg(feature = "php")]
#[test]
fn a_literal_types_and_an_initializer_flows_into_its_property() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php(LITERALS);
    let end = at(LITERALS, "return;", 0);
    let ty = |v: &str| fa.inferred_type_via_bag(v, end);
    assert_eq!(ty("a"), Some(T::Numeric));
    assert_eq!(ty("b"), Some(T::String));
    assert_eq!(ty("c"), Some(T::Bool));
    assert_eq!(ty("d"), Some(T::Open(Box::new(T::text("app")), Beside::Anything)), "the initializer of an untyped property, or what another file writes");
    assert_eq!(ty("e"), Some(T::Open(Box::new(T::Numeric), Beside::Anything)));
}

const FLOWING_LITERALS: &str = "<?php
class K {
    const C = 11;
    public $p = 12;
    public function f($q = 13) {
        static $s = 14;
        $a = 15;
        $a += 16;
        g(17);
        $b = $a + 18;
        $c = -19;
        $d = [20 => 21];
        switch ($a) { case 22: break; }
        return 23;
    }
}
";

/// A literal states its kind only where its value flows on: a write, a
/// return, an argument, a declared initializer, a parameter's default, an
/// operand, an array entry's value (the literal's shape reads it). One
/// nothing reads that way (an array key, a `case` label) states nothing.
#[cfg(feature = "php")]
#[test]
fn a_literal_states_its_kind_only_where_its_value_flows() {
    use crate::model::file_analysis::{InferredType as T, Span};
    let fa = php(FLOWING_LITERALS);
    let lit = |needle: &str| {
        let start = at(FLOWING_LITERALS, needle, 0);
        let end = tree_sitter::Point { column: start.column + needle.len(), ..start };
        fa.expr_type_at_span(Span { start, end }, None)
    };
    for flowing in ["11", "12", "13", "14", "15", "16", "17", "18", "19", "21", "23"] {
        assert_eq!(lit(flowing), Some(T::Numeric), "`{flowing}` flows on");
    }
    for idle in ["20", "22"] {
        assert_eq!(lit(idle), None, "`{idle}` flows nowhere");
    }
}

/// Each member call's name and the one class its receiver resolves to, in
/// source order.
#[cfg(feature = "php")]
fn call_receivers(fa: &FileAnalysis) -> Vec<(String, Option<String>)> {
    use crate::model::file_analysis::{ReceiverPolicy, RefKind};
    fa.refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::MethodCall { constructs: false, .. }))
        .map(|r| (r.target_name.clone(), fa.receiver_classes(r, None, ReceiverPolicy::Navigate).single().map(str::to_string)))
        .collect()
}

#[cfg(feature = "php")]
fn calls_on(pairs: &[(&str, &str)]) -> Vec<(String, Option<String>)> {
    pairs.iter().map(|(m, c)| (m.to_string(), Some(c.to_string()))).collect()
}

const FLUENT_LSB: &str = "<?php
class Base {
    public static function make(): static { return new static(); }
    public function with(): static { return $this; }
}
class Kid extends Base {
    public function only() {}
}
Kid::make()->with()->only();
Base::make()->with();
$cls = Kid::class;
$cls::make()->only();
";

/// A fluent builder's `static` follows the class each call is made on, the
/// way Perl's `$self` does: `Kid::make()->with()` is a `Kid`, so `only`
/// resolves on `Kid`, through a class held in a variable too.
#[cfg(feature = "php")]
#[test]
fn a_fluent_chain_follows_the_class_the_call_is_made_on() {
    let fa = php(FLUENT_LSB);
    assert_eq!(
        call_receivers(&fa),
        calls_on(&[("make", "Kid"), ("with", "Kid"), ("only", "Kid"), ("make", "Base"), ("with", "Base"), ("make", "Kid"), ("only", "Kid")])
    );
    let ws = Workspace::new(&[("/fake/php/fluent.php", FLUENT_LSB)]);
    assert_eq!(ws.defs("fluent.php", "only();\nBase", 0), vec![site("fluent.php", 6, 20)]);
    assert_eq!(ws.defs("fluent.php", "only();\n", 0), vec![site("fluent.php", 6, 20)]);

    // the builder, the subclass and the chain each in a file of their own,
    // the bodies too: `return new static` and `return $this`
    let base = "<?php\nnamespace Lib;\n\nclass Base {\n    public static function make() { return new static(); }\n    public function with() { return $this; }\n}\n";
    let kid = "<?php\nnamespace App;\n\nuse Lib\\Base;\n\nclass Kid extends Base {\n    public function only() {}\n}\n";
    let run = "<?php\nnamespace App;\n\nKid::make()->with()->only();\n";
    let ws = Workspace::new(&[("/fake/php/Lib/Base.php", base), ("/fake/php/App/Kid.php", kid), ("/fake/php/App/run.php", run)]);
    assert_eq!(ws.defs("run.php", "only()", 0), vec![site("Kid.php", 6, 20)]);
    assert_eq!(ws.defs("run.php", "with()", 0), vec![site("Base.php", 5, 20)]);
}

const NEW_STATIC: &str = "<?php
class Base {
    public static function fresh() { return new static(); }
    public static function plain() { return new self(); }
    public function me() { return $this; }
    public function base() {}
}
class Kid extends Base {
    public function kid() {}
}
Kid::fresh()->kid();
Kid::plain()->base();
(new Kid())->me()->kid();
Base::fresh()->base();
";

/// `new static` is an instance of the class the call is made on and `new
/// self` of the class it is written in; `return $this` returns the object
/// the call is made on.
#[cfg(feature = "php")]
#[test]
fn new_static_follows_the_receiver_and_new_self_stays() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php(NEW_STATIC);
    assert_eq!(
        call_receivers(&fa),
        calls_on(&[
            ("fresh", "Kid"),
            ("kid", "Kid"),
            ("plain", "Kid"),
            ("base", "Base"),
            ("me", "Kid"),
            ("kid", "Kid"),
            ("fresh", "Base"),
            ("base", "Base"),
        ])
    );
    // asked of the class itself, with no call site, each answers the class
    // it is written in
    let ret = |m: &str| fa.find_method_return_type("Base", m, None, None);
    assert_eq!(ret("fresh"), Some(T::ClassName("Base".into())));
    assert_eq!(ret("me"), Some(T::ClassName("Base".into())));
}

const FORWARD_PARENT: &str = "<?php
class Base {
    public static function make() { return new static(); }
    public function base() {}
}
class Kid extends Base {
    public static function viaParent() { return parent::make(); }
    public function inst() { return parent::make(); }
    public function kid() {}
}
class Grand extends Kid {
    public function grand() {}
}
Kid::viaParent()->kid();
Grand::viaParent()->grand();
(new Grand())->inst()->grand();
";

/// `parent::m()` forwards the called class: the `static` in the method it
/// reaches is still the class the outer call was made on, here and through
/// an inherited caller, from a static method and an instance one alike.
/// The `parent` token itself still names the parent.
#[cfg(feature = "php")]
#[test]
fn a_parent_call_forwards_the_called_class() {
    let fa = php(FORWARD_PARENT);
    assert_eq!(
        call_receivers(&fa),
        calls_on(&[
            ("make", "Base"),
            ("make", "Base"),
            ("viaParent", "Kid"),
            ("kid", "Kid"),
            ("viaParent", "Grand"),
            ("grand", "Grand"),
            ("inst", "Grand"),
            ("grand", "Grand"),
        ])
    );
    let ws = Workspace::new(&[("/fake/php/fwd.php", FORWARD_PARENT)]);
    assert_eq!(ws.defs("fwd.php", "make(); }\n    public function inst", 0), vec![site("fwd.php", 2, 27)]);
}

/// The object a forwarding call runs on is read where the call is written,
/// whatever point the question about it is asked from: here a local typed
/// above the classes it calls.
#[cfg(feature = "php")]
#[test]
fn a_forwarded_receiver_is_read_at_the_call() {
    use crate::model::file_analysis::InferredType as T;
    let src = "<?php
function first() {
    $k = Kid::viaParent();
    return $k;
}
class Base {
    public static function make() { return new static(); }
}
class Kid extends Base {
    public static function viaParent() { return parent::make(); }
}
";
    let fa = php(src);
    assert_eq!(fa.inferred_type_via_bag("k", at(src, "return $k", 0)), Some(T::ClassName("Kid".into())));
}

const FORWARD_SELF: &str = "<?php
class Other {}
class Base {
    public static function make() { return new static(); }
    public static function viaSelf() { return self::make(); }
    public function base() {}
}
class Kid extends Base {
    public static function make() { return new Other(); }
    public function kid() {}
}
Kid::viaSelf()->kid();
Base::viaSelf()->base();
";

/// `self::m()` looks `m` up from the class it is written in, so a
/// subclass's override is not the method it runs, and it forwards the
/// called class, so that method's `static` is the subclass the outer call
/// was made on.
#[cfg(feature = "php")]
#[test]
fn a_self_call_forwards_the_called_class() {
    let fa = php(FORWARD_SELF);
    assert_eq!(
        call_receivers(&fa),
        calls_on(&[("make", "Base"), ("viaSelf", "Kid"), ("kid", "Kid"), ("viaSelf", "Base"), ("base", "Base")])
    );
    let ws = Workspace::new(&[("/fake/php/fwd.php", FORWARD_SELF)]);
    assert_eq!(ws.defs("fwd.php", "make(); }", 0), vec![site("fwd.php", 3, 27)]);
}

const STATIC_RETURN: &str = "<?php
class Query {
    public function where(): static {}
    public function maybe(): ?static {}
    public function again(): self {}
    public function query() {}
    public function orNull(): static|null {}
    public function nullOr(): null|static {}
}
class Users extends Query {
    public function active() {}
}
function run(Users $u) {
    $u->where()->active();
    $u->maybe()->active();
    $u->again()->query();
    $u->orNull()->active();
    $u->nullOr()->active();
}
";

/// A declared `static` return is the class the call is made on, or null
/// where the type says so (`?static`, `static|null`, `null|static`), and `self` the class
/// the method is written in.
#[cfg(feature = "php")]
#[test]
fn a_static_return_is_the_class_the_call_is_made_on() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php(STATIC_RETURN);
    assert_eq!(
        call_receivers(&fa),
        calls_on(&[
            ("where", "Users"),
            ("active", "Users"),
            ("maybe", "Users"),
            ("active", "Users"),
            ("again", "Users"),
            ("query", "Query"),
            ("orNull", "Users"),
            ("active", "Users"),
            ("nullOr", "Users"),
            ("active", "Users"),
        ])
    );
    let or_null = |class: &str| {
        crate::model::file_analysis::join_all(&[T::ClassName(class.into()), T::Undef], &crate::model::file_analysis::Unordered)
    };
    assert_eq!(fa.find_method_return_type("Query", "orNull", None, None), or_null("Query"));
    assert_eq!(fa.find_method_return_type("Users", "maybe", None, None), or_null("Users"));
    assert_eq!(fa.find_method_return_type("Users", "where", None, None), Some(T::ClassName("Users".into())));
    assert_eq!(fa.find_method_return_type("Query", "where", None, None), Some(T::ClassName("Query".into())));
    assert_eq!(fa.find_method_return_type("Users", "again", None, None), Some(T::ClassName("Query".into())));
}

/// A parameter, a return and a property read the type their docblock
/// states: a comment is the more exact of two declarations. It never
/// contradicts the code, a null the code allows stays, and a tool's own tag
/// is read before the plain one.
#[cfg(feature = "php")]
#[test]
fn a_docblock_types_what_it_documents() {
    let src = r#"<?php
namespace App;
interface Animal {}
class Dog implements Animal { public string $name; }
class Rock {}
class Farm {
    /** @var Dog[] */
    private array $dogs = [];
    /** @var Dog */
    private $guard;
    /**
     * Those of a name.
     *
     * @param  list<Dog>  $dogs  the ones to look in
     * @param  array{
     *     name: string,
     *     age?: int,
     * } $by
     * @param string|null $or
     * @return array<string, Dog>
     */
    public function named(array $dogs, $by, $or = null) { $dogs; $by; $or; }
    /** @return Dog */
    public function animal(): Animal {}
    /** @return Rock */
    public function kept(): Dog {}
    /** @return Dog */
    public function maybe(): ?Animal {}
    /**
     * @return array
     * @phpstan-return Dog
     */
    public function tool() {}
    /** @return $this the farm */
    public function open() {}
    /** @return ($x is null ? Dog : Rock) */
    public function either($x) {}
    /** @param Dog ...$all */
    public function all(...$all) { $all; }
    public function __construct(
        /** @var Dog */
        private Animal $first,
    ) { $this->dogs; $this->guard; $this->first; }
}
class Small extends Farm {}
"#;
    let fa = php(src);
    let returned = |class: &str, m: &str| fa.find_method_return_type(class, m, None, None).map(|t| fa.render_type(&t));
    let farm = |m: &str| returned("App\\Farm", m);
    assert_eq!(farm("named").as_deref(), Some("array<string, App\\Dog>"));
    assert_eq!(farm("animal").as_deref(), Some("App\\Dog"), "the comment is the more exact");
    assert_eq!(farm("kept").as_deref(), Some("App\\Dog"), "the comment contradicts the code");
    assert_eq!(farm("maybe").as_deref(), Some("App\\Dog|null"), "the code allows null");
    assert_eq!(farm("tool").as_deref(), Some("App\\Dog"));
    assert_eq!(returned("App\\Small", "open").as_deref(), Some("App\\Small"));
    assert_eq!(farm("either").as_deref(), Some("App\\Dog|App\\Rock"));
    let read = |of: &str| {
        let start = src.rfind(of).unwrap();
        let row = src[..start].matches('\n').count();
        let col = start - src[..start].rfind('\n').unwrap() - 1;
        let span = Span { start: Point::new(row, col), end: Point::new(row, col + of.len() - 1) };
        fa.expr_type_whole(span, None).map(|t| fa.render_type(&t))
    };
    assert_eq!(read("$dogs;").as_deref(), Some("list<App\\Dog>"));
    assert_eq!(read("$by;").as_deref(), Some("array{age?: int|float, name: string}"));
    assert_eq!(read("$or;").as_deref(), Some("string|null"));
    assert_eq!(read("$all;").as_deref(), Some("list<App\\Dog>"));
    assert_eq!(read("$this->dogs;").as_deref(), Some("array<int|float|string|…, App\\Dog|…>"), "a write elsewhere may put more there");
    assert_eq!(read("$this->guard;").as_deref(), Some("App\\Dog"));
    assert_eq!(read("$this->first;").as_deref(), Some("App\\Dog"));
}

/// A member a class's docblock declares is one: it is found, typed, listed
/// and renamed as one the class writes, which it gives way to.
#[cfg(feature = "php")]
#[test]
fn a_docblock_declares_members() {
    const LIB: &str = r#"<?php
namespace Lib;
/**
 * @method static \Lib\Store store(string|null $name = null, int ...$more) The store.
 * @method $this keep()
 * @method static static make(array $of = ['a', 'b'], $by = null)
 * @method written()
 * @property-read Store|null $current what is open
 */
class Cache { public function written(): Store {} }
class Store { public function get() {} }
class Fast extends Cache {}
"#;
    const APP: &str = r#"<?php
namespace App;
use Lib\Cache;
use Lib\Fast;
Cache::store('a')->get();
$c = Fast::make();
$c->keep()->current->get();
$c->written()->get();
"#;
    let w = Workspace::new(&[("/w/Lib.php", LIB), ("/w/App.php", APP)]);
    let lib = |row, col| ("Lib.php".to_string(), row, col);
    assert_eq!(w.defs("/w/App.php", "store('a')", 1), [lib(3, 29)]);
    assert_eq!(w.defs("/w/App.php", "get();", 1), [lib(10, 30)], "what a documented method returns");
    assert_eq!(w.defs("/w/App.php", "keep()", 1), [lib(4, 17)]);
    assert_eq!(w.defs("/w/App.php", "current", 1), [lib(7, 30)]);
    assert_eq!(w.defs("/w/App.php", "written()", 1), [lib(9, 30)], "the one the class writes runs");
    let fa = php(LIB);
    let store = fa.symbols().named("store").next().unwrap();
    let crate::model::file_analysis::SymbolDetail::Sub { params, .. } = &store.detail else { panic!("a method") };
    let listed: Vec<_> = params.iter().map(|p| (p.name.as_str(), p.default.as_deref())).collect();
    assert_eq!(listed, [("$name", Some("null")), ("...$more", None)]);
    assert_eq!(fa.symbols().named("make").next().unwrap().arity.map(|a| (a.required, a.total)), Some((0, 2)));
    let returned = |class: &str, m: &str| fa.find_method_return_type(class, m, None, None).map(|t| fa.render_type(&t));
    assert_eq!(returned("Lib\\Fast", "make").as_deref(), Some("Lib\\Fast"));
    assert_eq!(returned("Lib\\Cache", "written").as_deref(), Some("Lib\\Store"));
}

/// A class or a parameter a docblock names is found and renamed with the
/// ones in the code, whatever tag it stands under; a template parameter is
/// no class.
#[cfg(feature = "php")]
#[test]
fn a_name_in_a_docblock_is_a_reference() {
    const LIB: &str = "<?php
namespace Lib;
class Dog {}
";
    const APP: &str = r#"<?php
namespace App;
use Lib\Dog;
/**
 * @template T
 * @extends Base<Dog, T>
 */
class Farm {
    /**
     * @param array<string, Dog>|\Lib\Dog $dogs all of them
     * @param T $other
     * @throws Dog
     */
    function named($dogs, $other) { return $dogs; }
}
"#;
    let ws = Workspace::new(&[("/w/Dog.php", LIB), ("/w/Farm.php", APP)]);
    assert_eq!(
        ws.renames("/w/Dog.php", "Dog", 0),
        [
            site("Dog.php", 2, 6),
            site("Farm.php", 2, 8),
            site("Farm.php", 5, 17),
            site("Farm.php", 9, 28),
            site("Farm.php", 9, 38),
            site("Farm.php", 11, 15),
        ]
    );
    assert_eq!(
        ws.renames("/w/Farm.php", "dogs; }", 0),
        [site("Farm.php", 9, 43), site("Farm.php", 13, 20), site("Farm.php", 13, 44)]
    );
}

/// A loop reads what a docblock says its collection holds, an array's
/// values and a class's type arguments alike.
/// `@var` over a statement types what the statement writes, or else what its
/// variable holds from there to the next write, never as less than the code
/// says; `@global` types what `global` brings in.
#[cfg(feature = "php")]
#[test]
fn a_comment_over_a_statement_types_its_variables() {
    let src = r#"<?php
class Animal {}
class Dog extends Animal { public string $name; }
class Rock {}
function find(): ?Animal {}
/** @global Dog $theGlobal */
function f($m, $rows, Dog $known) {
    /** @var Dog $named */
    $named = $m->get();
    /** @var Dog */
    $unnamed = $m->get();
    /** @var Dog $sharper */
    $sharper = find();
    /** @var Animal $broader */
    $broader = new Dog();
    /** @var Rock $wrong */
    $wrong = new Dog();
    /** @var Dog $before */
    $before = $m->get();
    $before = new Rock();
    /** @var Dog $m */
    if ($m) { }
    /** @var Animal $known */
    /**
     * @var Dog  $first
     * @var Rock $second
     */
    [$first, $second] = $rows;
    /**
     * @var string $key
     * @var Dog    $row
     */
    foreach ($rows as $key => $row) { $body = [$key, $row]; }
    /** @var Dog[] $empty */
    $empty = [];
    /** @var Dog $null */
    $null = null;
    /** @var Dog $list */
    $list = [];
    global $theGlobal;
    if ($rows) {
        /** @var Dog $merged */
        $merged = $rows->get();
    } else {
        $merged = new Rock();
    }
    $after = [$named, $unnamed, $sharper, $broader, $wrong, $before, $m, $known, $first, $second, $theGlobal, $merged, $empty[$key], $null, $list];
}
"#;
    let fa = php(src);
    let read = |of: &str| {
        let on = |l: &str| l.contains("= [").then(|| [",", "]"].iter().find_map(|end| l.find(&format!("{of}{end}")))).flatten();
        let (row, column) = src.lines().enumerate().find_map(|(row, l)| Some((row, on(l)?))).unwrap();
        let span = Span { start: Point::new(row, column), end: Point::new(row, column + of.len()) };
        fa.expr_type_whole(span, None).map(|t| fa.render_type(&t))
    };
    for (variable, holds) in [
        ("$named", "Dog"),
        ("$unnamed", "Dog"),
        ("$sharper", "Dog"),
        ("$empty[$key]", "Hopefully<Dog>"),
        ("$null", "Dog|null"),
        ("$list", "array{}"),
        ("$broader", "Dog"),
        ("$wrong", "Dog"),
        ("$before", "Rock"),
        ("$m", "Dog"),
        ("$known", "Dog"),
        ("$first", "Dog"),
        ("$second", "Rock"),
        ("$key", "string"),
        ("$row", "Dog"),
        ("$theGlobal", "Dog|…"),
        ("$merged", "Dog|Rock"),
    ] {
        assert_eq!(read(variable).as_deref(), Some(holds), "{variable}");
    }
}

#[cfg(feature = "php")]
#[test]
fn a_loop_reads_what_a_docblock_says_is_in_it() {
    let src = r#"<?php
class Dog {}
/**
 * @param array<string, Dog> $map
 * @param \Traversable<int, Dog> $walk
 */
function f(array $map, $walk) {
    foreach ($map as $k => $one) { $k; $one; }
    foreach ($walk as $two) { $two; }
}
"#;
    let fa = php(src);
    let read = |row: usize, of: &str| {
        let col = src.lines().nth(row).unwrap().rfind(of).unwrap();
        let span = Span { start: Point::new(row, col), end: Point::new(row, col + of.len() - 1) };
        fa.expr_type_whole(span, None).map(|t| fa.render_type(&t))
    };
    assert_eq!(read(7, "$k;").as_deref(), Some("string"));
    assert_eq!(read(7, "$one;").as_deref(), Some("Dog"));
    assert_eq!(read(8, "$two;").as_deref(), Some("Dog"));
}

/// A name a docblock declares is no class: a template parameter is its
/// bound, an alias what it spells, in the class's own docblock and in its
/// members'. A type nothing reads types nothing.
#[cfg(feature = "php")]
#[test]
fn a_name_a_docblock_declares_is_no_class() {
    let fa = php(
        r#"<?php
class Model {}
/**
 * @template T of Model
 * @template U
 * @phpstan-type Row array{id: int}
 * @phpstan-import-type Other from Elsewhere as Theirs
 */
class Query {
    /** @return T */
    function first() {}
    /** @return U */
    function second() {}
    /** @return Row */
    function row() {}
    /** @return Theirs */
    function theirs() {}
    /** @return Model::KINDS_* */
    function kind() {}
    /** @return Model<int> |> what */
    function broken() {}
    /** @return class-string<Model> */
    function name() {}
    /** @return \Closure(int $x, string): Model */
    function make() {}
}
"#,
    );
    let returned = |m: &str| fa.find_method_return_type("Query", m, None, None).map(|t| fa.render_type(&t));
    assert_eq!(returned("first").as_deref(), Some("Model"));
    assert_eq!(returned("second").as_deref(), Some("unknown"));
    assert_eq!(returned("row").as_deref(), Some("array{id: int|float}"));
    assert_eq!(returned("theirs"), None);
    assert_eq!(returned("kind"), None);
    assert_eq!(returned("broken"), None);
    assert_eq!(returned("name").as_deref(), Some("string"));
    assert_eq!(returned("make").as_deref(), Some("Closure(int|float, string): Model"));
}

/// `self` stands in an intersection as in a union, spaces and case are
/// PHP's to ignore, and a type cut short or with an unknown part in it is
/// read as nothing.
#[cfg(feature = "php")]
#[test]
fn a_written_type_reads_whole_or_not_at_all() {
    let fa = php(
        "<?php
interface Tagged { function tag(); }
class Item {
    function both(): self & Tagged {}
    function dnf(): (SELF&Tagged) | NULL {}
    function wide(): (self&Tagged)|int|null {}
    function odd(): object|Item {}
}
",
    );
    let ty = |m: &str| fa.find_method_return_type("Item", m, None, None).map(|t| fa.render_type(&t));
    assert_eq!(ty("both").as_deref(), Some("Item&Tagged"));
    assert_eq!(ty("dnf").as_deref(), Some("Item&Tagged|null"));
    assert_eq!(ty("wide").as_deref(), Some("int|float|(Item&Tagged)|null"));
    assert_eq!(ty("odd"), None);
}

/// A union with a relative class in it is read arm by arm: `static` is the
/// class the call is made on, `self` and `parent` the ones the site names.
/// An arm nothing reads still leaves the whole unread.
#[cfg(feature = "php")]
#[test]
fn a_union_says_static_self_and_parent_beside_its_other_arms() {
    let fa = php(
        "<?php
class Root { function up() {} }
class Date extends Root {
    function add(): static|false {}
    function either(): Other|self|null {}
    function above(): parent|string {}
    function odd(): static|object {}
    function take(self|false $d) { $d->own(); }
    function own() {}
}
class Holiday extends Date { function party() {} }
(new Holiday)->add()->party();
",
    );
    let ty = |class: &str, m: &str| fa.find_method_return_type(class, m, None, None).map(|t| fa.render_type(&t));
    assert_eq!(ty("Holiday", "add").as_deref(), Some("bool|Holiday"));
    assert_eq!(ty("Date", "add").as_deref(), Some("bool|Date"));
    assert_eq!(ty("Holiday", "either").as_deref(), Some("Date|Other|null"));
    assert_eq!(ty("Date", "above").as_deref(), Some("string|Root"));
    assert_eq!(ty("Date", "odd"), None);
    let hoped = |m: &str| {
        let call = fa.refs().iter().find(|r| r.target_name == m && matches!(r.kind, crate::model::file_analysis::RefKind::MethodCall { .. }));
        fa.receiver_classes(call.unwrap(), None, crate::model::file_analysis::ReceiverPolicy::Navigate).hoped().map(str::to_string)
    };
    assert_eq!(hoped("own").as_deref(), Some("Date"));
    assert_eq!(hoped("party").as_deref(), Some("Holiday"));
}

const STATIC_CALL: &str = "<?php
class Thing { public function thing() {} }
class Special { public function special() {} }
class Base {
    public static function create() { return static::build(); }
    public static function pinned() { return self::build(); }
    public static function build(): Thing {}
}
class Kid extends Base {
    public static function build(): Special {}
}
Kid::create()->special();
Base::create()->thing();
Kid::pinned()->thing();
";

/// `static::m()` in an inherited method calls `m` of the class the call is
/// made on, so a subclass's override answers; `self::m()` stays with the
/// class the method is written in.
#[cfg(feature = "php")]
#[test]
fn static_calls_in_an_inherited_method_dispatch_on_the_subclass() {
    let fa = php(STATIC_CALL);
    let receivers: Vec<(String, Option<String>)> =
        call_receivers(&fa).into_iter().filter(|(m, _)| !matches!(m.as_str(), "build" | "create" | "pinned")).collect();
    assert_eq!(
        receivers,
        [("special".to_string(), Some("Special".to_string())), ("thing".into(), Some("Thing".into())), ("thing".into(), Some("Thing".into()))]
    );
    // in the body itself, with no call site, `static::` is the class the
    // method is written in
    let build: Vec<(String, Option<String>)> = call_receivers(&fa).into_iter().filter(|(m, _)| m == "build").collect();
    assert_eq!(build, calls_on(&[("build", "Base"), ("build", "Base")]));
}


/// An override answers for its class: a parent declared in the same file
/// never stands in for the child's own method.
#[cfg(feature = "php")]
#[test]
fn an_override_answers_for_its_class() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php("<?php
class Thing {}
class Special {}
class Base {
    public function build(): Thing {}
    public function keep(): Thing {}
}
class Kid extends Base {
    public function build(): Special {}
}
");
    let ret = |c: &str, m: &str| fa.find_method_return_type(c, m, None, None);
    assert_eq!(ret("Kid", "build"), Some(T::ClassName("Special".into())));
    assert_eq!(ret("Base", "build"), Some(T::ClassName("Thing".into())));
    assert_eq!(ret("Kid", "keep"), Some(T::ClassName("Thing".into())), "an inherited method");
}

/// A callable that declares no return returns what its body returns; a
/// closure's `return` is the closure's, never the callable's around it,
/// and a returned closure is the value.
#[cfg(feature = "php")]
#[test]
fn an_undeclared_return_is_what_the_body_returns() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php("<?php
class Clock { public function tick() {} }
class Box {
    public function clock() { return new Clock(); }
    public function sorted(array $xs) {
        usort($xs, function ($a, $b) { return 1; });
        $f = function () { return new Box(); };
        return new Clock();
    }
    public function maker() { return function () { return new Clock(); }; }
    public function declared(): Box { return new Clock(); }
}
function clock() { return new Clock(); }
");
    let clock = Some(T::ClassName(ObjectOf::exactly("Clock")));
    let ret = |m: &str| fa.find_method_return_type("Box", m, None, None);
    assert_eq!(ret("clock"), clock);
    assert_eq!(ret("sorted"), clock, "the closures' returns are their own");
    assert!(
        matches!(ret("maker"), Some(T::CodeRef { return_edge: Some(_) })),
        "a closure is no `Clock`: it is the closure"
    );
    assert_eq!(ret("declared"), Some(T::ClassName("Box".into())), "a declared return is the value");
    assert_eq!(fa.sub_return_type_at_arity("clock", Some(0)), clock, "a function");
}

/// A callable that yields returns a `Generator`, whatever its `return`
/// says; a closure's or an arrow function's `yield` is its own, and a
/// declared return still answers first.
#[cfg(feature = "php")]
#[test]
fn a_callable_that_yields_returns_a_generator() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php("<?php
namespace App;
class Clock {}
class Box {
    public function gen() { yield 1; return new Clock(); }
    public function delegates() { yield from [1, 2]; }
    public function outer() {
        $f = function () { yield 1; };
        $g = fn() => yield 2;
        return new Clock();
    }
    public function declared(): \\Iterator { yield 1; }
    public function spelled(): \\Generator { return make(); }
}
function produce() { yield 1; }
");
    let generator = Some(T::ClassName("Generator".into()));
    let ret = |m: &str| fa.find_method_return_type("App\\Box", m, None, None);
    assert_eq!(ret("gen"), generator, "a `return` beside a `yield` types nothing");
    assert_eq!(ret("delegates"), generator, "`yield from`");
    assert_eq!(ret("outer"), Some(T::ClassName(ObjectOf::exactly("App\\Clock"))), "the closures yield, not the method");
    assert_eq!(ret("declared"), Some(T::ClassName("Iterator".into())), "a declared return answers first");
    assert_eq!(ret("spelled"), generator, "the class a written `\\Generator` names");
    assert_eq!(fa.sub_return_type_at_arity("produce", Some(0)), generator, "a function");
}

/// A `use` path no dependency map lists completes as the bare word typed,
/// from the in-scope universe, exactly as before the slot read it.
#[cfg(feature = "php")]
#[test]
fn an_unlisted_use_path_falls_back_to_the_typed_word() {
    let got = completions("<?php\nclass Paper {}\nuse Vendor\\Pa|");
    assert!(got.iter().any(|(l, _)| l == "Paper"), "{got:?}");
}

/// The completion items at `|` in `src`, asked as the editor asks: the file
/// indexed, the cursor's buffer the one written.
#[cfg(feature = "php")]
fn completions(src: &str) -> Vec<(String, Option<tower_lsp::lsp_types::CompletionItemKind>)> {
    completion_items(src).into_iter().map(|i| (i.label, i.kind)).collect()
}

#[cfg(feature = "php")]
fn completion_items(src: &str) -> Vec<tower_lsp::lsp_types::CompletionItem> {
    completion_items_in("complete.php", "php", src)
}

#[cfg(any(feature = "php", feature = "cpp"))]
fn completion_items_in(path: &str, lang: &str, src: &str) -> Vec<tower_lsp::lsp_types::CompletionItem> {
    let at = src.find('|').expect("a cursor");
    let src = format!("{}{}", &src[..at], &src[at + 1..]);
    let row = src[..at].matches('\n').count();
    let point = tree_sitter::Point { row, column: at - src[..at].rfind('\n').map_or(0, |n| n + 1) };
    let path = std::path::PathBuf::from(path);
    let driver = crate::build::language_driver::LanguageRegistry::compiled();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(path.clone(), driver.for_path(&path).unwrap().analyze(&src));
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let tree = driver.for_path(&path).unwrap().make_parser().parse(&src, None).unwrap();
    let store = crate::index::open_docs::OpenDocs::new();
    let canon = crate::util::canonical_path::CanonicalPath::fixture(path);
    let (items, _) = crate::lsp::backend::pack_completion(&store, &fa, &src, &tree, point, lang, Some(&canon), &idx, None, crate::lsp::symbols::MethodTypes::InList);
    items
}

/// `/w/main.php`, `src` with the item `label` picked at its `|` (the one
/// whose detail starts with `from`), beside a shop and a zoo that both
/// declare a `Dog`.
#[cfg(feature = "php")]
fn picked(src: &str, label: &str, from: &str) -> Option<String> {
    let shop = "<?php\nnamespace Shop;\nclass Dog {}\nclass Ledger {}\nfunction shop_open() {}\nconst SHOP_SIZE = 3;\n";
    let zoo = "<?php\nnamespace Zoo;\nclass Dog {}\n";
    let at = src.find('|').expect("a cursor");
    let src = src.replacen('|', "", 1);
    let offset = |p: tower_lsp::lsp_types::Position| {
        src.split_inclusive('\n').take(p.line as usize).map(str::len).sum::<usize>() + p.character as usize
    };
    let row = src[..at].matches('\n').count();
    let point = tree_sitter::Point { row, column: at - src[..at].rfind('\n').map_or(0, |n| n + 1) };
    let reg = crate::build::language_driver::LanguageRegistry::compiled();
    let driver = reg.for_id("php").unwrap();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    for (path, text) in [("/w/shop.php", shop), ("/w/zoo.php", zoo), ("/w/main.php", src.as_str())] {
        idx.insert_workspace_for_test(path.into(), driver.analyze(text));
    }
    let path = std::path::PathBuf::from("/w/main.php");
    let fa = idx.workspace_file_for_test(&path).unwrap();
    let tree = driver.make_parser().parse(&src, None).unwrap();
    let store = crate::index::open_docs::OpenDocs::new();
    let canon = crate::util::canonical_path::CanonicalPath::fixture(path);
    let (items, _) = crate::lsp::backend::pack_completion(&store, &fa, &src, &tree, point, "php", Some(&canon), &idx, None, crate::lsp::symbols::MethodTypes::InList);
    let item = items.into_iter().find(|i| i.label == label && i.detail.as_deref().unwrap_or_default().starts_with(from))?;
    let word = src[..at].rfind(|c: char| !c.is_alphanumeric() && c != '_').map_or(0, |n| n + 1);
    let mut out = format!("{}{}{}", &src[..word], item.insert_text.as_ref().unwrap_or(&item.label), &src[at..]);
    for edit in item.additional_text_edits.into_iter().flatten() {
        assert_eq!(edit.range.start, edit.range.end);
        out.insert_str(offset(edit.range.start), &edit.new_text);
    }
    Some(out)
}

#[cfg(feature = "php")]
#[test]
fn a_name_from_another_file_brings_its_use_line() {
    assert_eq!(
        picked("<?php\nnamespace App;\n\nnew Led|;\n", "Ledger", "Shop\\Ledger").as_deref(),
        Some("<?php\nnamespace App;\n\nuse Shop\\Ledger;\n\nnew Ledger;\n")
    );
    assert_eq!(
        picked("<?php\nnamespace App;\n\nshop_o|();\n", "shop_open", "Shop").as_deref(),
        Some("<?php\nnamespace App;\n\nuse function Shop\\shop_open;\n\nshop_open();\n")
    );
    assert_eq!(
        picked("<?php\nnamespace App;\n\necho SHOP|;\n", "SHOP_SIZE", "Shop").as_deref(),
        Some("<?php\nnamespace App;\n\nuse const Shop\\SHOP_SIZE;\n\necho SHOP_SIZE;\n")
    );
}

/// What already reaches a name is what is written: its namespace, a `use`
/// line, an alias, a qualifier typed. A leaf that means another name here
/// is left to it, and the new one is written whole.
#[cfg(feature = "php")]
#[test]
fn a_name_from_another_file_is_written_as_the_file_reaches_it() {
    for (src, from, after) in [
        ("<?php\nnamespace Shop;\nnew Do|;", "Shop\\Dog", "<?php\nnamespace Shop;\nnew Dog;"),
        ("<?php\nuse Shop\\Dog;\nnew Do|;", "Shop\\Dog", "<?php\nuse Shop\\Dog;\nnew Dog;"),
        ("<?php\nuse Shop\\Dog as Pup;\nnew Do|;", "Shop\\Dog", "<?php\nuse Shop\\Dog as Pup;\nnew Pup;"),
        ("<?php\nuse Shop\\Dog;\nnew Do|;", "Zoo\\Dog", "<?php\nuse Shop\\Dog;\nnew \\Zoo\\Dog;"),
        ("<?php\nnamespace Shop;\nnew Dog;\nnew Do|;", "Zoo\\Dog", "<?php\nnamespace Shop;\nnew Dog;\nnew \\Zoo\\Dog;"),
        ("<?php\nnamespace Shop;\nnew Do|;", "Zoo\\Dog", "<?php\nnamespace Shop;\n\nuse Zoo\\Dog;\n\nnew Dog;"),
        ("<?php\nnew Shop\\Do|;", "Shop\\Dog", "<?php\nnew Shop\\Dog;"),
    ] {
        assert_eq!(picked(src, "Dog", from).as_deref(), Some(after), "{src}");
    }
}

/// `new` takes a class and a call a function; a name being declared and a
/// variable take none.
#[cfg(feature = "php")]
#[test]
fn a_place_is_offered_only_the_names_it_can_read() {
    assert_eq!(picked("<?php\nnew shop_o|;", "shop_open", "Shop"), None);
    assert_eq!(picked("<?php\nLed|();", "Ledger", "Shop"), None);
    assert_eq!(picked("<?php\nclass Led| {}", "Ledger", "Shop"), None);
    assert_eq!(picked("<?php\n$Led|;", "Ledger", "Shop"), None);
    assert!(picked("<?php\nLed|;", "Ledger", "Shop").is_some());
    assert!(picked("<?php\nif (is_a($x, Led|::class)) {}", "Ledger", "Shop").is_some());
}

/// A line half typed, with code below it, reads the name all the same.
#[cfg(feature = "php")]
#[test]
fn a_name_still_being_typed_is_completed() {
    for (src, class, function) in [
        ("<?php\nshop|\n$x = 1;", false, true),
        ("<?php\n$y = shop|\n$x = 1;", false, true),
        ("<?php\nif (Led|", true, false),
        ("<?php\n$y = new Led|\n$x = 1;", true, false),
        ("<?php\n$y = new shop|\n$x = 1;", false, false),
        ("<?php\nclass Kennel { private Led|\n}", true, false),
        ("<?php\nfunction shop|", false, false),
        ("<?php\nclass Led|", false, false),
    ] {
        let got = (picked(src, "Ledger", "Shop").is_some(), picked(src, "shop_open", "Shop").is_some());
        assert_eq!(got, (class, function), "{src}");
    }
}

/// A closure is no name to write.
#[cfg(feature = "php")]
#[test]
fn a_closure_is_not_offered() {
    assert!(!labels("<?php\n$f = function () {};\nclo|;").iter().any(|l| l.contains("closure")));
}

/// A file's own class is listed by the leaf its code writes.
#[cfg(feature = "php")]
#[test]
fn a_files_own_class_is_listed_by_its_leaf() {
    assert_eq!(picked("<?php\nnamespace App;\nclass Kennel {}\nnew Ken|;", "Kennel", "").as_deref(), Some("<?php\nnamespace App;\nclass Kennel {}\nnew Kennel;"));
}

/// Every pack's member item replaces the member as written up to the
/// cursor, not only php's: a C++ `w.wi|` item's edit covers `wi`.
#[cfg(feature = "cpp")]
#[test]
fn a_cpp_member_item_replaces_the_written_prefix() {
    use tower_lsp::lsp_types::{CompletionTextEdit, Position, Range};
    let items = completion_items_in("complete.cpp", "cpp", "struct W { int width; int height; };\nint f(W w) { return w.wi|; }\n");
    let item = items.iter().find(|i| i.label == "width").expect("the member");
    let range = |c0, c1| Range { start: Position { line: 1, character: c0 }, end: Position { line: 1, character: c1 } };
    match &item.text_edit {
        Some(CompletionTextEdit::Edit(e)) => assert_eq!((e.new_text.as_str(), e.range), ("width", range(22, 24))),
        other => panic!("{other:?}"),
    }
}

#[cfg(feature = "php")]
fn labels(src: &str) -> Vec<String> {
    let mut out: Vec<String> = completions(src).into_iter().map(|(l, _)| l).collect();
    out.sort();
    out
}

#[cfg(feature = "php")]
const SHAPES: &str = "<?php
namespace App;
class Base {
    public $shared;
    public static $count = 0;
    const LIMIT = 3;
    public function greet() {}
    public static function make(): static {}
}
class Kid extends Base {
    public ?Kid $next;
    public function run(Base $b) {
        CURSOR
    }
}
";

/// After `->` or `?->` a member is one of the object's methods or
/// properties; after `::` one of the class's methods, constants or static
/// properties (written `$x`), or `class`.
#[cfg(feature = "php")]
#[test]
fn member_completion_offers_what_the_operator_reaches() {
    let at = |hole: &str| labels(&SHAPES.replace("CURSOR", hole));
    let instance = ["greet", "make", "shared"];
    assert_eq!(at("$b->|"), instance, "a typed parameter");
    assert_eq!(at("$b?->|"), instance, "the nullsafe operator");
    assert_eq!(at("$this->|"), ["greet", "make", "next", "run", "shared"], "the class the method is written in");
    assert_eq!(at("$this->next->|"), ["greet", "make", "next", "run", "shared"], "a chain");
    let statics = ["$count", "LIMIT", "class", "greet", "make"];
    assert_eq!(at("Base::|"), statics, "a class name");
    assert_eq!(at("parent::|"), statics, "the parent");
    assert_eq!(at("self::|"), ["$count", "LIMIT", "class", "greet", "make", "run"], "the enclosing class");
    assert_eq!(at("static::|"), ["$count", "LIMIT", "class", "greet", "make", "run"], "the called class");
    assert_eq!(at("Base::make()->|"), instance, "a call on the class");
    assert_eq!(at("Base::make()::|"), statics, "the class of what a call gives");
    assert_eq!(at("$b->gr|eet();"), instance, "completing in place of a member");
}

/// A typed `$` writes the member as declared, so the access reaches only
/// the namespaces whose members `::` writes so: static properties, never a
/// method, a constant or `class`.
#[cfg(feature = "php")]
#[test]
fn a_typed_dollar_offers_only_static_properties() {
    let at = |hole: &str| labels(&SHAPES.replace("CURSOR", hole));
    assert_eq!(at("self::$|"), ["$count"]);
    assert_eq!(at("Base::$co|"), ["$count"]);
    assert_eq!(at("self::|"), ["$count", "LIMIT", "class", "greet", "make", "run"], "nothing typed");
}

/// A `spelled` namespace lists every member it offers as declared, methods
/// as well as fields, here and across files: the listing is the
/// namespace's, not the member kind's.
#[cfg(feature = "php")]
#[test]
fn a_spelled_namespace_lists_its_methods_as_declared() {
    use crate::model::file_analysis::{MemberReach, SpaceSet};
    let driver = crate::build::language_driver::LanguageRegistry::compiled().for_path(std::path::Path::new("x.php")).unwrap();
    let declared = |src: &str, path: &str| {
        let mut fa = driver.analyze_with_path(src, Some(std::path::Path::new(path)));
        fa.edit_symbols(|sym| {
            if matches!(sym.kind, SymKind::Method) {
                sym.presentation.set_label(Some(format!("{}()", sym.name)));
            }
        });
        fa
    };
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test("/w/Base.php".into(), declared("<?php\nclass Base { public static function make() {} }\n", "/w/Base.php"));
    let fa = declared("<?php\nclass Kid extends Base { public static function build() {} }\n", "/w/Kid.php");
    let method = fa.member_spaces().id_of("method").unwrap();
    let reach = |spelled| MemberReach { spaces: SpaceSet::of(method), forward: SpaceSet::default(), spelled };
    let labels = |spelled| {
        let mut out: Vec<String> =
            fa.complete_members_for_class("Kid", Some(&idx), None, false, Some(reach(spelled))).into_iter().map(|c| c.label).collect();
        out.sort();
        out
    };
    assert_eq!(labels(SpaceSet::of(method)), ["build()", "make()"], "local and cross-file");
    assert_eq!(labels(SpaceSet::default()), ["build", "make"], "a namespace not spelled lists names");
}

/// A static property completes as written, `$` and all, whether or not the
/// `$` is typed: the item replaces a typed `$`, never doubling it.
#[cfg(feature = "php")]
#[test]
fn a_static_property_replaces_a_typed_dollar() {
    use tower_lsp::lsp_types::{CompletionTextEdit, Position};
    let edit = |hole: &str| {
        let item = completion_items(&SHAPES.replace("CURSOR", hole)).into_iter().find(|i| i.label == "$count");
        match item.and_then(|i| i.text_edit) {
            Some(CompletionTextEdit::Edit(e)) => Some((e.new_text, e.range.start, e.range.end)),
            _ => None,
        }
    };
    let at = |col| Position { line: 12, character: col };
    assert_eq!(edit("self::|"), Some(("$count".into(), at(14), at(14))), "nothing typed");
    assert_eq!(edit("self::$|"), Some(("$count".into(), at(14), at(15))), "the `$` typed");
    assert_eq!(edit("self::$co|"), Some(("$count".into(), at(14), at(17))), "a prefix typed");
}

/// `::` reaches an instance method only where the call forwards the object
/// the calling code runs on: from an instance method (or a closure in one)
/// of the class named or one it extends. Elsewhere only static methods are
/// offered; constants, static properties and `class` everywhere.
#[cfg(feature = "php")]
#[test]
fn an_instance_method_is_offered_after_double_colon_only_where_the_call_forwards() {
    let src = "<?php
namespace App;
class Base {
    const LIMIT = 3;
    public static $count = 0;
    public function greet() {}
    public static function make() {}
    public function look() { BASE }
}
class Kid extends Base {
    public function run() { KID }
    public static function build() { STATIC }
}
class Stranger {
    public function run() { STRANGER }
}
function free() { FREE }
";
    let at = |hole: &str, cursor: &str| {
        let mut s = src.to_string();
        for h in ["BASE", "KID", "STATIC", "STRANGER", "FREE"] {
            s = s.replace(h, if h == hole { cursor } else { "" });
        }
        labels(&s)
    };
    let forwarded = ["$count", "LIMIT", "class", "greet", "look", "make"];
    let statics = ["$count", "LIMIT", "class", "make"];
    assert_eq!(at("KID", "parent::|"), forwarded, "the parent, from an instance method");
    assert_eq!(at("KID", "Base::|"), forwarded, "an ancestor by name");
    assert_eq!(at("KID", "$f = function () { parent::| };"), forwarded, "a closure runs on the method's object");
    assert_eq!(at("STATIC", "parent::|"), statics, "a static method runs on no object");
    assert_eq!(at("STRANGER", "Base::|"), statics, "a class outside the lineage");
    assert_eq!(at("BASE", "Kid::|"), ["$count", "LIMIT", "build", "class", "make"], "a descendant");
    assert_eq!(at("FREE", "Base::|"), statics, "free code");
    assert_eq!(at("FREE", "Stranger::|"), ["class"], "a class with nothing reachable still offers `class`");
}

#[cfg(feature = "php")]
const ACCESS: &str = "<?php
namespace App;
class Base {
    public $open;
    protected $kin;
    private $mine;
    const OPEN = 1;
    protected const KIN = 2;
    private const MINE = 3;
    public function greet() {}
    protected function normalize() {}
    private function secret() {}
    public function __construct(protected int $made, private int $own) {}
    public function here() { HERE }
}
class Kid extends Base {
    public function run(Base $b) { KID }
}
class Stranger {
    public function run(Base $b) { STRANGER }
}
";

/// A private member is named only from its own class, a protected one
/// from its class and the classes extending it, a public one anywhere.
#[cfg(feature = "php")]
#[test]
fn a_protected_member_is_offered_in_its_class_and_descendants() {
    let at = |hole: &str, cursor: &str| {
        let mut src = ACCESS.to_string();
        for h in ["HERE", "KID", "STRANGER"] {
            src = src.replace(h, if h == hole { cursor } else { "" });
        }
        labels(&src)
    };
    assert_eq!(
        at("HERE", "$this->|"),
        ["__construct", "greet", "here", "kin", "made", "mine", "normalize", "open", "own", "secret"],
        "its own class names every member"
    );
    assert_eq!(
        at("KID", "$this->|"),
        ["__construct", "greet", "here", "kin", "made", "normalize", "open", "run"],
        "a subclass names the protected, not the private"
    );
    assert_eq!(
        at("KID", "$b->|"),
        ["__construct", "greet", "here", "kin", "made", "normalize", "open"],
        "on any receiver of the family"
    );
    assert_eq!(
        at("KID", "parent::|"),
        ["KIN", "OPEN", "__construct", "class", "greet", "here", "normalize"],
        "the parent's protected methods and constants"
    );
    assert_eq!(at("STRANGER", "$b->|"), ["__construct", "greet", "here", "open"], "outside the family");
    assert_eq!(at("STRANGER", "Base::|"), ["OPEN", "class"], "outside the family, instance methods unreached");
}

/// A parent names its child's protected members on a receiver typed as
/// the child, never its private ones; a class outside the lineage names
/// neither.
#[cfg(feature = "php")]
#[test]
fn a_parent_is_offered_its_childs_protected_members() {
    let src = "<?php
namespace App;
class Base {
    public function look(Kid $k) { HERE }
}
class Kid extends Base {
    public $open;
    protected $kin;
    private $mine;
    protected function normalize() {}
}
class Stranger {
    public function look(Kid $k) { THERE }
}
";
    let at = |hole: &str| {
        let other = if hole == "HERE" { "THERE" } else { "HERE" };
        labels(&src.replace(hole, "$k->|").replace(other, ""))
    };
    assert_eq!(at("HERE"), ["kin", "look", "normalize", "open"], "the parent");
    assert_eq!(at("THERE"), ["look", "open"], "outside the lineage");
}

/// A member and a constant or property of one name are two members, each
/// offered where its operator reaches it.
#[cfg(feature = "php")]
#[test]
fn a_method_and_a_property_of_one_name_are_both_offered() {
    use tower_lsp::lsp_types::CompletionItemKind as K;
    let src = "<?php
class Box {
    public $size;
    const size = 1;
    public function size() {}
    public function go() { $this->| }
}
";
    let mut items = completions(src);
    items.sort_by_key(|(l, k)| (l.clone(), format!("{k:?}")));
    assert_eq!(items, [("go".to_string(), Some(K::METHOD)), ("size".into(), Some(K::FIELD)), ("size".into(), Some(K::METHOD))]);
}

/// A local is offered below its first write in the body that writes it,
/// as Perl offers a `my` below its declaration, though it binds from the
/// top of the body.
#[cfg(feature = "php")]
#[test]
fn a_local_is_offered_below_its_first_write() {
    let src = "<?php
function f($p) {
    $early = 1;

    $late = 2;

    $late = 3;
}
";
    let fa = php(src);
    let offered = |row: usize| -> Vec<String> {
        let mut out: Vec<String> = crate::lsp::symbols::in_scope_completion(&fa, tree_sitter::Point::new(row, 4))
            .into_iter()
            .map(|c| c.label)
            .filter(|l| ["p", "early", "late"].contains(&l.as_str()))
            .collect();
        out.sort();
        out
    };
    assert_eq!(offered(3), ["early", "p"], "above the first write");
    assert_eq!(offered(5), ["early", "late", "p"], "below it");
    assert!(fa.resolve_variable("late", tree_sitter::Point::new(3, 4)).is_some(), "it still binds from the top");
}

/// A local first written further down a loop's body is in force at the
/// body's top on every pass after the first, so it is offered there.
#[cfg(feature = "php")]
#[test]
fn a_loop_carried_local_is_offered_above_its_write() {
    let src = "<?php
function f($xs) {
    foreach ($xs as $x) {

        $acc = $x;
    }
}
";
    let fa = php(src);
    let offered = |row: usize| -> Vec<String> {
        crate::lsp::symbols::in_scope_completion(&fa, tree_sitter::Point::new(row, 8))
            .into_iter()
            .map(|c| c.label)
            .filter(|l| l == "acc")
            .collect()
    };
    assert_eq!(offered(3), ["acc"], "a later pass reaches it");
}

/// A receiver the written buffer leaves untyped is typed on the buffer the
/// sentinel finished only where the written one failed to parse the
/// access: `Foo::` at the end of a block is an ERROR, so the finished
/// buffer types `Foo`; `$u->go()` parsed, so its untyped `$u` stays
/// untyped and the finished buffer is never analyzed.
#[cfg(feature = "php")]
#[test]
fn the_finished_buffer_is_analyzed_only_where_the_written_one_failed_to_parse() {
    let driver = crate::build::language_driver::LanguageRegistry::compiled().for_path(std::path::Path::new("t.php")).unwrap();
    let ask = |src: &str, cursor_after: &str| {
        let cursor = src.find(cursor_after).unwrap() + cursor_after.len();
        let fa = driver.analyze(src);
        let mut parser = driver.make_parser();
        let tree = parser.parse(src, None).unwrap();
        let analyzed = std::cell::Cell::new(0);
        let completed = |patched: &str| {
            analyzed.set(analyzed.get() + 1);
            driver.analyze(patched)
        };
        let sp = crate::build::cursor_sentinel::sentinel_parse(&mut parser, &php_pack(), src, &tree, cursor).unwrap();
        let ctx = crate::build::cursor_sentinel::member_completion_ctx(&sp, &php_pack(), &fa, None, &completed, None).unwrap();
        (ctx.receiver_type.and_then(|t| t.class_name().map(str::to_string)), analyzed.get())
    };
    let error = "<?php\nclass Foo { const X = 1; }\nfunction f() {\n  Foo::\n}\n";
    assert_eq!(ask(error, "  Foo::"), (Some("Foo".to_string()), 1));
    let parsed = "<?php\nfunction f($u) {\n  $u->go();\n}\n";
    assert_eq!(ask(parsed, "$u->"), (None, 0));
}

const HOVERS: &str = "<?php
namespace App;

/**
 * A box of things.
 */
class Foo {
    /** How many. */
    public int $n;

    /**
     * Make a Foo.
     *
     * @param int $n the count
     */
    public function __construct(int $n) { $this->n = $n; }

    /** Twice the count. */
    public function twice(): int { return $this->n * 2; }

    // Not a docblock.
    public function me() { return $this; }

    /** @return static */
    public function tagged() { return $this; }
}

class Bar {}

/** Build one. */
function make(int $k): Foo { return new Foo($k); }

function run() {
    $f = new Foo(1);
    $g = $f->twice();
    $f = new Bar();
    return [$f, $g];
}
";

/// The hover at `needle` (+`offset`) in the indexed file `path`.
#[cfg(feature = "php")]
fn php_hover(idx: &crate::index::module_index::ModuleIndex, path: &str, src: &str, needle: &str, offset: usize) -> String {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    let fa = idx.workspace_file_for_test(std::path::Path::new(path)).unwrap();
    let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from(path)));
    let docs = OpenDocs::new();
    let cs = resolve(&docs, &fa, key, at(src, needle, offset), Some(idx), OverrideScope::default()).with_source(src);
    crate::lsp::symbols::pack_hover_markdown(&cs, "php").unwrap_or_default()
}

/// Every local is listed — in hover and the outline — by the `$x` it is
/// written as, whichever site declares it, and the spelling costs none of
/// the facts the site's other captures state.
#[cfg(feature = "php")]
#[test]
fn a_local_is_listed_by_its_written_spelling_at_every_declaring_site() {
    let src = "<?php
function all(int $p, ...$v) {
    $a = 1;
    $r = &$a;
    $c ??= 2;
    [$l1, $l2] = [1, 2];
    ['k' => $kv] = ['k' => 1];
    foreach ([1] as $e) {}
    foreach ([1] as &$br) {}
    foreach ([1] as $fk => $fv) {}
    foreach ([1] as $gk => &$gv) {}
    try {} catch (\\Exception $ex) {}
    global $gl;
    static $st = 1;
    $fn = function () use (&$hoisted) {};
}
class P { public function __construct(private int $promo) {} }
$top = 1;
";
    let fa = php(src);
    let names = [
        "p", "v", "a", "r", "c", "l1", "l2", "kv", "e", "br", "fk", "fv", "gk", "gv", "ex", "gl", "st", "fn", "hoisted", "promo", "top",
    ];
    for name in names {
        // A parameter's key is spelled bare, as a call names it (`f(p: 1)`).
        let syms: Vec<_> = fa.symbols().iter().filter(|s| s.name == name && s.kind != SymKind::HashKeyDef).collect();
        assert!(!syms.is_empty(), "`${name}` is declared");
        for s in syms {
            assert_eq!(s.listed_name(), format!("${name}"), "{:?}", s.kind);
        }
    }
    let ty = |name: &str, needle: &str| fa.inferred_type_via_bag(name, at(src, needle, 0)).map(|t| fa.render_type(&t));
    // the value each write's `@flow.target` states still lands
    assert_eq!(ty("a", "$fn = "), Some("int|float".to_string()));
    assert_eq!(ty("st", "$fn = "), Some("int|float".to_string()));
    assert_eq!(ty("ex", "{}\n    global"), Some("Exception".to_string()));
    assert_eq!(ty("p", "$fn = "), Some("int|float".to_string()));
    assert_eq!(ty("promo", "{} }"), Some("int|float".to_string()));
    // a by-reference capture still declares in the function around the closure
    let hoisted = fa.symbols().iter().find(|s| s.name == "hoisted").unwrap();
    let all = fa.symbols().iter().find(|s| s.name == "all").unwrap();
    assert!(crate::model::file_analysis::contains_point(&all.span, fa.scope(hoisted.scope).span.start));
    assert_ne!(fa.scope(hoisted.scope).span, fa.scope(fa.scope_at(at(src, "use (&", 0)).unwrap()).span);
    // a script's top-level local is in the outline as written
    assert!(fa.document_symbols().iter().any(|o| o.name == "$top"));
}

/// A typed local hovers by its `$x`, and at a write it hovers the value
/// that write gives — the write lands after its right side is read, so
/// the cursor on its left side is before it.
#[cfg(feature = "php")]
#[test]
fn a_write_hovers_the_value_it_writes() {
    let path = "/fake/php/App/hovers.php";
    let idx = php_indexed(&[(path, HOVERS)]);
    let hover = |needle: &str| php_hover(&idx, path, HOVERS, needle, 1);
    assert!(hover("$f = new Foo").contains("\n$f: App\\Foo\n"), "{}", hover("$f = new Foo"));
    assert!(hover("$g = $f").contains("\n$g: int|float\n"), "{}", hover("$g = $f"));
    assert!(hover("$f = new Bar").contains("\n$f: App\\Bar\n"), "{}", hover("$f = new Bar"));
    // a read between the writes holds the first
    assert!(hover("$f->twice").contains("\n$f: App\\Foo\n"), "{}", hover("$f->twice"));
    assert!(hover("$f, $g]").contains("\n$f: App\\Bar\n"), "{}", hover("$f, $g]"));
}

/// A docblock directly before a declaration is its documentation: its
/// description, without the frame or the tags. Any other comment, or a
/// docblock of tags alone, documents nothing.
#[cfg(feature = "php")]
#[test]
fn a_docblock_documents_the_declaration_it_precedes() {
    let fa = php(HOVERS);
    let doc = |name: &str| fa.symbols().iter().find(|s| s.name == name).and_then(|s| s.doc().map(str::to_string));
    assert_eq!(doc("App\\Foo").as_deref(), Some("A box of things."));
    assert_eq!(doc("n").as_deref(), Some("How many."));
    assert_eq!(doc("__construct").as_deref(), Some("Make a Foo."));
    assert_eq!(doc("twice").as_deref(), Some("Twice the count."));
    assert_eq!(doc("make").as_deref(), Some("Build one."));
    assert_eq!(doc("me"), None);
    assert_eq!(doc("tagged"), None);
    assert_eq!(doc("App\\Bar"), None);
}

/// A callable hovers as Perl's does: its declaration, where it lives, what
/// it returns (declared or inferred) and its docblock — at its
/// declaration and at a call alike.
#[cfg(feature = "php")]
#[test]
fn a_callable_hovers_its_owner_return_and_docblock() {
    let path = "/fake/php/App/hovers.php";
    let idx = php_indexed(&[(path, HOVERS)]);
    let hover = |needle: &str, offset: usize| php_hover(&idx, path, HOVERS, needle, offset);
    let twice = hover("twice(): int", 0);
    assert!(twice.contains("public function twice(): int"), "{twice}");
    assert!(twice.contains("*class App\\Foo*\n\n*returns: int|float*\n\nTwice the count."), "{twice}");
    assert_eq!(hover("twice();", 0), twice, "a call shows what the declaration does");
    let me = hover("me()", 0);
    // TODO(pack-receiver-symbol): `return $this` hands back the receiver,
    // but php never declares `$this`, so there is no spelling to name it by.
    assert!(me.contains("*class App\\Foo*\n\n*returns: App\\Foo, the receiver's class (`Self`)*"), "an inferred return: {me}");
    assert!(!me.contains("Not a docblock"), "{me}");
    let make = hover("make(int", 0);
    assert!(make.contains("*function*\n\n*namespace App*\n\n*returns: App\\Foo*\n\nBuild one."), "{make}");
    let n = hover("$n;", 1);
    assert!(n.contains("$n: int|float") && n.ends_with("How many."), "{n}");
}

/// A construction's class token is the class — what goto-def lands on —
/// and the call of the class's constructor, shown under it as a member
/// call to it is: its declaration, class and docblock. In another file
/// too.
#[cfg(feature = "php")]
#[test]
fn a_construction_hovers_its_class_and_constructor() {
    let path = "/fake/php/App/hovers.php";
    let idx = php_indexed(&[(path, HOVERS)]);
    let hover = php_hover(&idx, path, HOVERS, "Foo(1)", 0);
    let (class, ctor) = hover.split_once("\n\n---\n\n").unwrap_or_else(|| panic!("{hover}"));
    assert!(class.starts_with("```php\nclass Foo\n```\n\n*class*") && class.ends_with("A box of things."), "{class}");
    assert!(ctor.contains("public function __construct(int $n)"), "{ctor}");
    assert!(ctor.contains("*class App\\Foo*") && ctor.ends_with("Make a Foo."), "{ctor}");
    // a class with no constructor has the one PHP gives it
    let bar = php_hover(&idx, path, HOVERS, "Bar()", 0);
    let (_, given) = bar.split_once("\n\n---\n\n").unwrap_or_else(|| panic!("{bar}"));
    assert_eq!(given, "```php\nBar()\n```\n\n*class App\\Bar*\n\nNo class here declares a constructor, so this one takes nothing.");

    let lib = "<?php\nnamespace Lib;\n\nclass Handler {\n    /** Wrap a level. */\n    public function __construct(int $level) {}\n}\n";
    let app = "<?php\nnamespace App;\n\nuse Lib\\Handler;\n\nfunction go() { return new Handler(1); }\n";
    let root = std::env::temp_dir().join(format!("php-ctor-hover-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let files: Vec<(String, &str)> =
        [("Handler.php", lib), ("go.php", app)].iter().map(|(n, s)| (root.join(n).to_string_lossy().to_string(), *s)).collect();
    for (p, s) in &files {
        std::fs::write(p, s).unwrap();
    }
    let idx = php_indexed(&files.iter().map(|(p, s)| (p.as_str(), *s)).collect::<Vec<_>>());
    let hover = php_hover(&idx, &files[1].0, app, "Handler(1)", 0);
    std::fs::remove_dir_all(&root).ok();
    let (_, ctor) = hover.split_once("\n\n---\n\n").unwrap_or_else(|| panic!("{hover}"));
    assert!(ctor.contains("public function __construct(int $level)"), "{ctor}");
    assert!(ctor.contains("*class Lib\\Handler*") && ctor.contains("Wrap a level.") && ctor.contains("Handler.php"), "{ctor}");
}

/// A free constant is a def in both of its spellings: a namespace-level
/// `const` files under the namespace in force, `define` under the global
/// namespace wherever it is written. Each is a constant, never a variable,
/// and is filed for linkage under its namespaced identity.
#[cfg(feature = "php")]
#[test]
fn a_free_constant_is_a_def_in_both_spellings() {
    use crate::model::file_analysis::SymbolFlags;
    let fa = php("<?php\nnamespace App;\nconst LIMIT = 3;\ndefine('MAX', 'x');\ndefine(\"MIN\", 1);\nclass C { const INNER = 1; }\n");
    let constants: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.flags.contains(SymbolFlags::CONSTANT))
        .map(|s| (s.name.clone(), s.package.clone(), fa.linkage_identity(s).into_owned()))
        .collect();
    assert_eq!(
        constants,
        [
            ("LIMIT".to_string(), Some("App".to_string()), "App\\LIMIT".to_string()),
            ("MAX".to_string(), None, "MAX".to_string()),
            ("MIN".to_string(), None, "MIN".to_string()),
        ]
    );
    assert!(fa.symbols().iter().filter(|s| s.flags.contains(SymbolFlags::CONSTANT)).all(|s| s.variable_decl().is_none()));
}

/// `isset`, `empty`, `eval` and `die` are words of the language, in any case: none
/// calls a function of that name, and the first two are a yes or a no.
#[cfg(feature = "php")]
#[test]
fn a_reserved_word_calls_no_function() {
    let src: &'static str = "<?php\nif (isset($a) && ISSET($b)) { eval($c); }\n$it = empty($a);\nf($it) or die(1);\n";
    let calls: Vec<_> = php(src).refs().iter().filter(|r| r.kind == crate::model::file_analysis::RefKind::FunctionCall).map(|r| r.target_name.clone()).collect();
    assert_eq!(calls, ["f"]);
    assert_eq!(Workspace::new(&[("/w/a.php", src)]).held("a.php"), ["bool"]);
}

/// A number's arguments are bounds and constants, a hyphenated word is one of
/// a tool's own, and a variance says how an argument may be used: a docblock
/// names no class by any of them.
#[cfg(feature = "php")]
#[test]
fn a_docblock_word_that_is_no_class_is_no_reference() {
    let src = "<?php
/**
 * @param int<0, max> $a
 * @param int-mask-of<SORT_ASC|Flags::*> $b
 * @param array<some-new-string, Dog> $c
 * @param Box<covariant Cat> $d
 */
function f($a, $b, $c, $d) {}
";
    let named: Vec<_> = php(src).refs().iter().filter(|r| r.kind == crate::model::file_analysis::RefKind::PackageRef).map(|r| r.target_name.clone()).collect();
    assert_eq!(named, ["Flags", "Dog", "Box", "Cat"]);
}

/// Each unknown name of `src`, a file of a project whose packages are all
/// installed, under a PHP that has `strlen` and `Closure` and whose next version
/// adds `later`: `line: severity: message`.
#[cfg(feature = "php")]
fn unknown_names(others: &[(&'static str, &'static str)], src: &'static str) -> Vec<String> {
    use crate::build::dependency_map::{DependencyMap, HeldName, Lane};
    use crate::model::file_analysis::{LaterNames, NameTable};
    let mine = "/fake/php/App/mine.php";
    let files: Vec<_> = others.iter().copied().chain([(mine, src)]).collect();
    let idx = php_indexed(&files);
    let names = [
        ("Closure", NameTable::Class),
        ("strlen", NameTable::Function),
        ("class_exists", NameTable::Function),
        ("function_exists", NameTable::Function),
        ("method_exists", NameTable::Function),
        ("is_callable", NameTable::Function),
        ("E_ALL", NameTable::Constant),
    ];
    let names = names.map(|(name, table)| HeldName { name: name.into(), file: 0, table }).into();
    let later = std::sync::Arc::new(LaterNames { names: vec![("later".to_string(), NameTable::Function)], methods: vec![("Clock".into(), "stop".into())] });
    idx.publish_map_for_test(DependencyMap::new(vec![Lane::Holds { files: vec!["/none.php".into()], names, later }], vec![], vec![]));
    let fa = idx.workspace_file_for_test(std::path::Path::new(mine)).unwrap();
    crate::lsp::symbols::collect_diagnostics(&fa, &idx, Default::default())
        .into_iter()
        .filter(|d| matches!(&d.code, Some(tower_lsp::lsp_types::NumberOrString::String(c)) if c.starts_with("unresolved-")))
        .map(|d| format!("{}: {:?}: {}", d.range.start.line, d.severity.unwrap(), d.message))
        .collect()
}

/// A class or a function that nothing declares is said, in the namespace the
/// file looks for it in, with the one other class it may have meant.
#[cfg(feature = "php")]
#[test]
fn a_name_nothing_declares_is_said() {
    let lib = ("/fake/php/Lib/lib.php", "<?php\nnamespace Lib;\nclass Cart {}\nfunction pack() {}\n");
    let src = "<?php
namespace App;
use Lib\\Crat;
new Crat;
new Cat;
new \\Lib\\Cart;
strln('a');
\\Lib\\pack();
strlen('a');
/** @param Dgo $d */
function f(\\Closure $c, $d) {}
";
    assert_eq!(
        unknown_names(&[lib], src),
        [
            "2: Warning: nothing declares the class `Lib\\Crat`",
            "3: Warning: nothing declares the class `Lib\\Crat`",
            "4: Warning: nothing declares the class `App\\Cat`",
            "9: Information: nothing declares the class `App\\Dgo`",
            "6: Warning: nothing declares the function `strln`",
        ]
    );
}

/// What may be there after all is not said to be missing: a name the file
/// asks for, one of a namespace no file here declares into, one written in
/// another case, one a newer PHP has, a namespace, and a constant a comment
/// names.
#[cfg(feature = "php")]
#[test]
fn a_name_that_may_be_there_is_not_said_to_be_missing() {
    let lib = ("/fake/php/Lib/lib.php", "<?php\nnamespace Lib\\Deep;\nclass Cart {}\n");
    let src = "<?php
namespace App;
use Lib\\Deep;
use Vendor\\Thing;
if (class_exists('App\\\\Extra')) { new Extra; }
if (class_exists(Other::class)) { new Other; }
if (\\function_exists('fast')) { fast(); }
new Thing;
new Deep\\CART;
later();
/** @param E_ALL $level */
function f($level) {}
";
    assert_eq!(unknown_names(&[lib], src), [] as [&str; 0]);
}

/// A call of a method the object's class doesn't have, and nothing it takes
/// methods from has, is said: a warning, and a hint where the value may be
/// another object that has it, of a class no file here declares included.
#[cfg(feature = "php")]
#[test]
fn a_method_nothing_declares_is_said() {
    let lib = ("/fake/php/Lib/lib.php", "<?php
namespace Lib;
interface Sound {}
class Animal { function eat() {} }
class Dog extends Animal implements Sound { function bark() {} static function make() {} public $name; }
class Cat extends Animal { function __get($n) {} }
interface Quiet {}
class Hush implements Quiet {}
");
    let src = "<?php
namespace App;
use Lib\\{Dog, Cat, Quiet, Sound};
(new Dog)->brak();
(new Dog)->bark();
(new Dog)->eat();
Dog::mkae();
Dog::make();
(new Cat)->purr();
function f(Dog|Cat $x, Sound $s) { $x->bark(); $s->growl(); }
class Mine { function run() { $this->go(); return function () { $this->went(); }; } }
function g(Quiet $q) { $q->run(); $q->growl(); }
";
    assert_eq!(
        unknown_names(&[lib], src),
        [
            "3: Warning: 'brak' is not defined in Lib\\Dog",
            "6: Warning: 'mkae' is not defined in Lib\\Dog",
            "8: Warning: 'purr' is not defined in Lib\\Cat",
            "9: Hint: 'bark' is not defined in Lib\\Cat, which $x may be",
            "9: Warning: 'growl' is not defined in Lib\\Sound",
            "10: Warning: 'go' is not defined in App\\Mine",
            "10: Hint: 'went' is not defined in App\\Mine",
            "11: Hint: 'run' is not defined in Lib\\Quiet",
            "11: Warning: 'growl' is not defined in Lib\\Quiet",
        ]
    );
}

/// What may answer the call after all keeps it quiet: a class below that has
/// the method, a trait's user, `__call`, a parent or a `@mixin` no file here
/// declares, though another class has its short name.
#[cfg(feature = "php")]
#[test]
fn a_method_that_may_be_there_is_not_said_to_be_missing() {
    let lib = ("/fake/php/Lib/lib.php", "<?php
namespace Lib;
interface Sound {}
class Dog implements Sound { function bark() {} }
class Any { function __call($n, $a) {} }
class AnyStatic { static function __callStatic($n, $a) {} }
class Base {}
class Far extends \\Vendor\\Base {}
/** @mixin \\Vendor\\Base */
class Blend {}
class Clock {}
trait Unused { function a() { $this->b(); } }
");
    let src = "<?php
namespace App;
use Lib\\{Sound, Any, AnyStatic, Far, Blend, Dog};
function f(Sound $s) { $s->bark(); }
(new Any)->x();
AnyStatic::x();
(new Far)->x();
(new Blend)->x();
(new Dog)->BARK();
";
    assert_eq!(unknown_names(&[lib], src), [] as [&str; 0]);
}

/// A declared `static` promises the called class or one below it, `$this` the
/// object itself.
#[cfg(feature = "php")]
#[test]
fn a_declared_static_may_be_a_class_below() {
    let src = "<?php
class Con {
  /** @return static */
  static function get() {}
  static function native(): static {}
  /** @return $this */
  function same() {}
}
class App extends Con { function locale() {} }
Con::get()->locale();
Con::native()->locale();
(new Con)->same()->locale();
App::get()->locale();
App::get()->nope();
";
    assert_eq!(
        unknown_names(&[], src),
        ["11: Warning: 'locale' is not defined in Con", "13: Warning: 'nope' is not defined in App"]
    );
}

/// Asking for a method keeps every call of that name in the file quiet, and
/// only of that name.
#[cfg(feature = "php")]
#[test]
fn a_method_asked_for_is_not_said_to_be_missing() {
    let src = "<?php
class Dog {}
$d = new Dog;
if (method_exists($d, 'bark')) { $d->bark(); }
if (is_callable([$d, 'sit'])) { $d->sit(); }
$d->roll();
";
    assert_eq!(unknown_names(&[], src), ["5: Warning: 'roll' is not defined in Dog"]);
}

/// A string that asks for a method refers to that method.
#[cfg(feature = "php")]
#[test]
fn a_method_asked_for_in_a_string_is_a_reference() {
    let src: &'static str = "<?php\nclass Dog { function bark() {} function sit() {} }\n$d = new Dog;\nmethod_exists($d, 'bark');\nis_callable([$d, 'sit']);\n";
    let w = Workspace::new(&[("/w/a.php", src)]);
    assert_eq!(w.defs("a.php", "bark');", 0), [site("a.php", 1, 21)]);
    assert_eq!(w.renames("a.php", "sit()", 0), [site("a.php", 1, 40), site("a.php", 4, 18)]);
}

/// A string that asks for a name refers to what it names.
#[cfg(feature = "php")]
#[test]
fn a_name_asked_for_in_a_string_is_a_reference() {
    let lib = ("/w/lib.php", "<?php\nnamespace Lib;\nclass Dog {}\nfunction run() {}\n");
    let ask = ("/w/ask.php", "<?php\nnamespace App;\nclass_exists('Lib\\Dog');\nfunction_exists(\"\\\\Lib\\\\run\");\nis_callable('Dog::bark');\n");
    let w = Workspace::new(&[lib, ask]);
    assert_eq!(w.defs("ask.php", "Dog');", 0), [site("lib.php", 2, 6)]);
    assert_eq!(w.renames("lib.php", "Dog", 0), [site("ask.php", 2, 18), site("lib.php", 2, 6)]);
    assert_eq!(w.renames("lib.php", "run", 0), [site("ask.php", 3, 24), site("lib.php", 3, 9)]);
}

/// A key in a string is its own text, and a constant's name between braces.
#[cfg(feature = "php")]
#[test]
fn a_bare_key_in_a_string_is_no_constant() {
    use crate::model::file_analysis::RefKind;
    let read = |src| php(src).refs().iter().filter(|r| r.kind == RefKind::Constant).map(|r| r.span.start.column).collect::<Vec<_>>();
    assert_eq!(read("<?php\necho \"$a[ID] {$a[ID]}\";\n"), [17]);
    assert_eq!(read("<?php\necho $a[ID];\n"), [8]);
}

/// Within a file a constant's uses — bare and `\`-qualified — land on it, hover with its value's type, and
/// rename together; `$LIMIT` is another name, and a function of the same
/// name is another table.
#[cfg(feature = "php")]
#[test]
fn a_free_constant_resolves_within_its_file() {
    let src: &'static str = "<?php\nnamespace App;\nconst LIMIT = 3;\nfunction LIMIT() {}\n$LIMIT = 'x';\necho LIMIT;\necho \\App\\LIMIT;\nLIMIT();\necho $LIMIT;\n";
    let ws = Workspace::new(&[("/fake/php/App/c.php", src)]);
    for (needle, offset) in [("LIMIT;", 0), ("\\App\\LIMIT", 5)] {
        assert_eq!(ws.defs("c.php", needle, offset), [site("c.php", 2, 6)], "{needle}");
    }
    assert_eq!(ws.defs("c.php", "LIMIT();\necho", 0), [site("c.php", 3, 9)], "the call is the function's");
    assert_eq!(
        ws.renames("c.php", "LIMIT = 3", 0),
        [site("c.php", 2, 6), site("c.php", 5, 5), site("c.php", 6, 10)]
    );
    let idx = php_indexed(&[("/fake/php/App/c.php", src)]);
    let hover = php_hover(&idx, "/fake/php/App/c.php", src, "LIMIT;", 0);
    assert!(hover.contains("constant") && hover.contains("int"), "{hover}");
}

const PHP_LIB_CONSTS: (&str, &str) = ("/fake/php/Lib/consts.php", "<?php\nnamespace Lib;\nconst LIMIT = 3;\nconst ONLY = 1;\n");
const PHP_OTHER_CONSTS: (&str, &str) = ("/fake/php/Other/consts.php", "<?php\nnamespace Other;\nconst LIMIT = 'x';\n");

/// A constant is its namespace-qualified identity across files, as a
/// function is: a `use const` row binds its leaf, a qualified spelling
/// names one constant, a same-leaf constant of another namespace never
/// answers for it, and one nothing indexed declares widens out loud.
#[cfg(feature = "php")]
#[test]
fn a_constant_is_its_identity_across_files() {
    use tree_sitter::Point;
    let a = (
        "/fake/php/App/a.php",
        "<?php\nnamespace App;\nuse const Other\\LIMIT;\nfunction caller() {\n    return LIMIT . \\Lib\\LIMIT . ONLY;\n}\n",
    );
    let idx = php_indexed(&[PHP_LIB_CONSTS, PHP_OTHER_CONSTS, a]);
    let lands = |at: Point| php_landing(&idx, a.0, at).0;
    let other = [("Other/consts.php".to_string(), 2, None)];
    assert_eq!(lands(Point::new(4, 11)), other, "a bare use through its `use const` row");
    assert_eq!(lands(Point::new(2, 16)), other, "the row's own leaf");
    assert_eq!(lands(Point::new(4, 24)), [("Lib/consts.php".to_string(), 2, None)], "a qualified use");
    assert_eq!(
        lands(Point::new(4, 32)),
        [("Lib/consts.php".to_string(), 3, Some("widened: `Lib\\ONLY` stands in for `App\\ONLY`".to_string()))]
    );
    let msg = "nothing indexed declares `App\\ONLY`; resolved by its leaf to `Lib\\ONLY`".to_string();
    assert_eq!(php_widening(&idx, a.0), [(4, 32, msg)]);

    let ws = Workspace::new(&[PHP_LIB_CONSTS, PHP_OTHER_CONSTS, a]);
    assert_eq!(
        ws.renames("Other/consts.php", "LIMIT", 0),
        [site("a.php", 2, 16), site("a.php", 4, 11), site("consts.php", 2, 6)]
    );
    assert_eq!(ws.renames("Lib/consts.php", "LIMIT", 0), [site("a.php", 4, 24), site("consts.php", 2, 6)]);
}

/// A bare constant looks up the namespace in force's constant first and
/// the global one — `const` or `define` — only when the namespace
/// declares none, across files.
#[cfg(feature = "php")]
#[test]
fn a_bare_constant_tries_its_namespace_then_the_global_constant() {
    use tree_sitter::Point;
    let global = ("/fake/php/0/global.php", "<?php\nconst TWICE = 1;\ndefine('GONE', 2);\n");
    let own = ("/fake/php/App/own.php", "<?php\nnamespace App;\nconst TWICE = 3;\n");
    let b = ("/fake/php/App/b.php", "<?php\nnamespace App;\necho TWICE;\necho GONE;\necho \\TWICE;\n");
    let g = ("/fake/php/0/g.php", "<?php\necho App\\TWICE;\n");
    let idx = php_indexed(&[global, own, b, g]);
    assert_eq!(php_landing(&idx, b.0, Point::new(2, 5)).0, [("App/own.php".to_string(), 2, None)]);
    assert_eq!(php_landing(&idx, b.0, Point::new(3, 5)).0, [("0/global.php".to_string(), 2, None)]);
    assert_eq!(php_landing(&idx, b.0, Point::new(4, 6)).0, [("0/global.php".to_string(), 1, None)]);
    assert!(php_widening(&idx, b.0).is_empty());
    assert_eq!(php_landing(&idx, g.0, Point::new(1, 9)).0, [("App/own.php".to_string(), 2, None)], "namespace-qualified");
    let ws = Workspace::new(&[global, own, b, g]);
    assert_eq!(ws.renames("own.php", "TWICE", 0), [site("b.php", 2, 5), site("g.php", 1, 9), site("own.php", 2, 6)]);
    assert_eq!(ws.renames("global.php", "TWICE", 0), [site("b.php", 4, 6), site("global.php", 1, 6)]);
}

/// `Foo::X` is the class's member, never a free constant of the same
/// leaf; a builtin constant or literal names nothing indexed, so it has no
/// definition, no rename and no diagnostic.
#[cfg(feature = "php")]
#[test]
fn a_class_constant_and_a_builtin_are_no_free_constant() {
    let src: &'static str = "<?php\nnamespace App;\nclass Foo { const X = 1; }\nconst X = 2;\necho Foo::X;\necho X . PHP_EOL;\n$t = true;\n$n = null;\n";
    let ws = Workspace::new(&[("/fake/php/App/x.php", src)]);
    assert_eq!(ws.defs("x.php", "X;\necho X", 0), [site("x.php", 2, 18)]);
    assert_eq!(ws.defs("x.php", "X . PHP", 0), [site("x.php", 3, 6)]);
    assert!(ws.defs("x.php", "PHP_EOL", 0).is_empty());
    assert_eq!(ws.ask("x.php", "PHP_EOL", 0, |cs| cs.renameable()), Ok(false));
    let idx = php_indexed(&[("/fake/php/App/x.php", src)]);
    let fa = idx.workspace_file_for_test(std::path::Path::new("/fake/php/App/x.php")).unwrap();
    let messages: Vec<String> = crate::lsp::symbols::collect_diagnostics(&fa, &idx, Default::default())
        .into_iter()
        .map(|d| d.message)
        .collect();
    assert!(messages.is_empty(), "{messages:?}");
}

/// `\f()` names the global function, whatever the namespace in force
/// declares: the leading `\` skips the namespace rung.
#[cfg(feature = "php")]
#[test]
fn a_global_qualified_call_reaches_the_global_function() {
    use tree_sitter::Point;
    let global = ("/fake/php/0/global.php", "<?php\nfunction f() {}\n");
    let own = ("/fake/php/App/own.php", "<?php\nnamespace App;\nfunction f() {}\n");
    let b = ("/fake/php/App/b.php", "<?php\nnamespace App;\n\\f();\nf();\n");
    let idx = php_indexed(&[global, own, b]);
    assert_eq!(php_landing(&idx, b.0, Point::new(2, 1)).0, [("0/global.php".to_string(), 1, None)]);
    assert_eq!(php_landing(&idx, b.0, Point::new(3, 0)).0, [("App/own.php".to_string(), 2, None)]);
    let ws = Workspace::new(&[global, own, b]);
    assert_eq!(ws.renames("global.php", "f()", 0), [site("b.php", 2, 1), site("global.php", 1, 9)]);
}

/// The narrowing builtins answer in their global-qualified spelling too —
/// `\is_null`, `\die`, `\exit` — and a spelling qualified by any other
/// namespace is somebody else's function.
#[cfg(feature = "php")]
#[test]
fn a_global_qualified_builtin_narrows() {
    let foo = Some(InferredType::ClassName("Lib\\Foo".into()));
    let src = "<?php\nnamespace App;\nuse Lib\\Foo;\nfunction f(?Foo $y) {\n    if (!\\is_null($y)) { $y->run(); }\n    if (!App\\is_null($y)) { $y->run(); }\n    if (!namespace\\is_null($y)) { $y->run(); }\n}\n";
    let fa = php(src);
    let mut rows: Vec<(usize, Option<InferredType>)> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "run" && matches!(r.kind, crate::model::file_analysis::RefKind::MethodCall { .. }))
        .map(|r| (r.span.start.row, fa.method_call_invocant_type(r, None)))
        .collect();
    rows.sort_by_key(|(row, _)| *row);
    let nullable = foo.clone().map(|t| InferredType::Optional(Box::new(t)));
    assert_eq!(rows, [(4, foo.clone()), (5, nullable.clone()), (6, nullable)]);

    for (body, exits) in [
        ("\\die(\"x\");", true),
        ("\\exit(1);", true),
        ("Lib\\die(\"x\");", false),
        ("namespace\\exit(1);", false),
    ] {
        let src = format!("<?php\nnamespace App;\nuse Lib\\Foo;\nfunction f($y) {{\n    if (!$y instanceof Foo) {body}\n    $y->run();\n}}\n");
        let fa = php(&src);
        let want = if exits { foo.clone() } else { None };
        assert_eq!(fa.inferred_type_via_bag("y", at(&src, "$y->run", 0)), want, "{body}");
    }
}

/// A constant and a variable spelled alike in one scope are two bindings:
/// each holds its own value, at its declaration's hover and at every read
/// — a read written above the constant's declaration included.
#[cfg(feature = "php")]
#[test]
fn a_constant_and_a_variable_of_one_name_hold_their_own_values() {
    let src: &'static str = "<?php\nnamespace App;\nfunction early() { return LIMIT; }\nconst LIMIT = 3;\n$LIMIT = 'x';\n$a = LIMIT;\n$b = $LIMIT;\n$c = \\App\\LIMIT;\n$d = $LIMIT;\necho $d;\n";
    let fa = php(src);
    let int = fa.inferred_type_via_bag("a", at(src, "$b", 0));
    let string = fa.inferred_type_via_bag("b", at(src, "$c", 0));
    assert!(int.as_ref().is_some_and(InferredType::is_known) && string.as_ref().is_some_and(InferredType::is_known));
    assert_ne!(int, string);
    assert_eq!(fa.inferred_type_via_bag("c", at(src, "$d", 0)), int, "a qualified read");
    assert_eq!(fa.inferred_type_via_bag("d", at(src, "echo $d", 0)), string, "the variable after the constant's reads");
    assert_eq!(fa.sub_return_type_at_arity("early", None), int, "a read above the declaration");

    let idx = php_indexed(&[("/fake/php/App/v.php", src)]);
    let constant = php_hover(&idx, "/fake/php/App/v.php", src, "LIMIT = 3", 0);
    let variable = php_hover(&idx, "/fake/php/App/v.php", src, "$LIMIT = 'x'", 1);
    assert!(constant.contains("int") && !constant.contains("'x'"), "{constant}");
    assert!(variable.contains("'x'") && !variable.contains("int"), "{variable}");
    let read = php_hover(&idx, "/fake/php/App/v.php", src, "$LIMIT;\n$c", 1);
    assert!(read.contains("'x'") && !read.contains("int"), "{read}");

    // `define` binds its value the same way, from inside a function too.
    let src = "<?php\nnamespace App;\nfunction boot() { define('MAX', 'x'); }\n$MAX = 1;\n$m = MAX;\necho $m;\n";
    let fa = php(src);
    assert_eq!(fa.inferred_type_via_bag("m", at(src, "echo $m", 0)), string);
}

/// A read of a constant another file declares holds that declaration's
/// value: `\Lib\LIMIT`, a `use const` row's leaf and a bare read in the
/// constant's namespace each, and a bare read its namespace declares
/// nothing for holds the global `define`'s.
#[cfg(feature = "php")]
#[test]
fn a_constant_read_holds_the_value_another_file_declares() {
    let lib = ("/fake/php/Lib/limits.php", "<?php\nnamespace Lib;\nconst LIMIT = 3;\n");
    let global = ("/fake/php/0/global.php", "<?php\ndefine('MAX', 'x');\n");
    let qualified = ("/fake/php/App/q.php", "<?php\nnamespace App;\n$a = \\Lib\\LIMIT;\n$m = MAX;\necho $a;\n");
    let imported = ("/fake/php/App/u.php", "<?php\nnamespace App;\nuse const Lib\\LIMIT;\n$a = LIMIT;\necho $a;\n");
    let bare = ("/fake/php/Lib/b.php", "<?php\nnamespace Lib;\n$a = LIMIT;\necho $a;\n");
    let idx = php_indexed(&[lib, global, qualified, imported, bare]);
    let ty = |(path, src): (&str, &str), var: &str| {
        use crate::build::language_driver::LanguageRegistry;
        use crate::model::file_analysis::{CrossFileLookup, ScopedLookup};
        let fa = idx.workspace_file_for_test(std::path::Path::new(path)).unwrap();
        let base: &dyn CrossFileLookup = &idx;
        let scoped = ScopedLookup::for_origin(base, &fa, None, LanguageRegistry::pack_visibility(&fa.language));
        fa.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(at(src, "echo", 0)), Some(&scoped))
    };
    let numeric = Some(InferredType::Numeric);
    assert_eq!(ty(qualified, "a"), numeric, "a qualified read");
    assert_eq!(ty(imported, "a"), numeric, "a read through `use const`");
    assert_eq!(ty(bare, "a"), numeric, "a bare read in the constant's namespace");
    assert_eq!(ty(qualified, "m"), Some(InferredType::text("x")), "the global fallback");
    let hover = php_hover(&idx, qualified.0, qualified.1, "$a;", 1);
    assert!(hover.contains("int"), "hover reads the same value: {hover}");
    // the value is the declaring file's: this file alone states none
    assert_eq!(php(qualified.1).inferred_type_via_bag("a", at(qualified.1, "echo", 0)), None);
}

/// A loop's head is what enters it or what a pass leaves; past it, what
/// its failed test or a `break` leaves; `break 2` leaves the loop around.
#[cfg(feature = "php")]
#[test]
fn php_a_loop_joins_its_entry_its_passes_and_its_exits() {
    use crate::model::file_analysis::InferredType as T;
    let src = "<?php
class A {}
class B {}
function f($c, $xs) {
    $x = new A();
    while ($c) { $u = $x; $x = new B(); }
    $v = $x;
    $y = new A();
    foreach ($xs as $i) { for ($j = 0; $j < 3; $j++) { if ($c) { $y = new B(); break 2; } } $y = new A(); }
    $w = $y;
    $z = new A();
    do { $z = new B(); } while ($c);
    $t = $z;
}
";
    let fa = php(src);
    let both = crate::model::file_analysis::join_all(&[T::ClassName(ObjectOf::exactly("A")), T::ClassName(ObjectOf::exactly("B"))], &crate::model::file_analysis::Unordered);
    assert_eq!(fa.inferred_type_via_bag("x", tree_sitter::Point { row: 5, column: 24 }), both, "a later pass reads the body's write");
    let at = |n: &str, row| fa.inferred_type_via_bag(n, tree_sitter::Point { row, column: 9 });
    assert_eq!(at("x", 6), both, "past the loop: either");
    assert_eq!(at("y", 9), both, "`break 2` carries the inner write past the outer loop");
    assert_eq!(at("z", 12), Some(T::ClassName(ObjectOf::exactly("B"))), "a `do` body always runs");
}

/// Past an `if` chain or a short circuit, a variable a branch rebinds holds
/// what every path leaves it: an arm's write, and the value entering the
/// branch where no arm writes or none runs.
#[cfg(feature = "php")]
#[test]
fn php_a_branch_joins_what_its_arms_leave() {
    use crate::model::file_analysis::InferredType as T;
    let src = "<?php
class A {}
class B {}
function f($c, $d) {
    $x = new A();
    if ($c) { $x = new B(); }
    $y = $x;
    $z = new A();
    if ($c) { $z = new B(); } elseif ($d) { g(); } else { $z = new B(); }
    $w = $z;
    $t = new A();
    $c && ($t = new B());
    $v = $t;
    $s = new A();
    if ($c) { $s = new B(); } else { $s = new B(); }
    $r = $s;
}
";
    let fa = php(src);
    let both = crate::model::file_analysis::join_all(&[T::ClassName(ObjectOf::exactly("A")), T::ClassName(ObjectOf::exactly("B"))], &crate::model::file_analysis::Unordered);
    let at = |n: &str, row| fa.inferred_type_via_bag(n, tree_sitter::Point { row, column: 9 });
    assert_eq!(at("x", 6), both, "an `if` with no `else`");
    assert_eq!(at("z", 9), both, "the `elseif` arm that does not write");
    assert_eq!(at("t", 12), both, "a short circuit");
    assert_eq!(at("s", 15), Some(T::ClassName(ObjectOf::exactly("B"))), "every arm writes");
}

/// A `foreach` binds its variable afresh each pass, a variable bound before
/// the loop included: what the body wrote last pass never reaches the next.
#[cfg(feature = "php")]
#[test]
fn php_a_foreach_variable_is_bound_each_pass() {
    let src = "<?php\nfunction f($xs, $c) {\n    $v = 1;\n    foreach ($xs as $v) {\n        echo $v;\n        if ($c) { $v = [$v]; }\n    }\n}\n";
    let fa = php(src);
    let t = fa.inferred_type_via_bag("$v", Point::new(4, 14));
    assert!(!matches!(t, Some(InferredType::ArrayRef | InferredType::Numeric)), "neither last pass's write nor the entry: {t:?}");
}

/// Past a `try`, a variable holds what the body leaves it or what a
/// `catch` does; a `catch` starts from any point the body could stop at;
/// a `finally` write is what comes past.
#[cfg(feature = "php")]
#[test]
fn php_a_try_joins_its_body_and_its_handlers() {
    use crate::model::file_analysis::InferredType as T;
    let src = "<?php
class A {}
class B {}
class C {}
function f() {
    $x = new A();
    try { $x = new B(); g(); } catch (Exception $e) { $u = $x; $x = new C(); }
    $v = $x;
    $y = new A();
    try { $y = new B(); } finally { $y = new C(); }
    $w = $y;
}
";
    let fa = php(src);
    let two = |a: &str, b: &str| crate::model::file_analysis::join_all(&[a, b].map(|c| T::ClassName(ObjectOf::exactly(c))), &crate::model::file_analysis::Unordered);
    let at = |n: &str, row, column| fa.inferred_type_via_bag(n, tree_sitter::Point { row, column });
    assert_eq!(at("x", 6, 63), two("A", "B"), "the handler starts from the entry or the body's write");
    assert_eq!(at("x", 7, 9), two("B", "C"), "past: the body's end or the handler's");
    assert_eq!(at("y", 10, 9), Some(T::ClassName(ObjectOf::exactly("C"))), "a `finally` runs on every path");
}


/// A `null` literal holds no value: joined with a typed path it makes the
/// place optional, and on its own it is `null`.
#[cfg(feature = "php")]
#[test]
fn php_a_null_literal_is_no_value() {
    use crate::model::file_analysis::InferredType as T;
    let src = "<?php
class A {}
function f($c) {
    $x = null;
    if ($c) { $x = new A(); }
    $y = $x;
    $z = null;
    $w = $z;
}
";
    let fa = php(src);
    let at = |n: &str, row| fa.inferred_type_via_bag(n, tree_sitter::Point { row, column: 9 });
    assert_eq!(at("x", 5), Some(T::Optional(Box::new(T::ClassName(ObjectOf::exactly("A"))))));
    assert_eq!(at("z", 7), Some(T::Undef));
}

/// A `null` beside an arm nothing types says only that the value may be
/// absent, not what it is: the return answers nothing rather than `null`.
#[cfg(feature = "php")]
#[test]
fn php_a_null_return_beside_an_untyped_one_answers_nothing() {
    let src = "<?php
class R {
    public function find($c) {
        if ($c) { return null; }
        return unknown_thing();
    }
    public function f() {
        $p = $this->find(1);
        echo $p;
    }
}
";
    let fa = php(src);
    assert_eq!(fa.inferred_type_via_bag("p", tree_sitter::Point { row: 8, column: 13 }), None);
}

#[cfg(feature = "php")]
#[test]
fn php_a_nullable_field_initialised_to_null_keeps_its_class() {
    let src = "<?php
class E {}
class C {
    private E|null $type = null;
    public function getType(): E|null { return $this->type; }
    public function setType(E $type): static { $this->type = $type; return $this; }
}
";
    let fa = php(src);
    assert_eq!(
        fa.sub_return_type_at_arity("getType", None),
        Some(InferredType::Optional(Box::new(InferredType::ClassName("E".into()))))
    );
}

#[cfg(feature = "php")]
#[test]
fn php_a_nullable_field_read_keeps_null_beside_a_class_write() {
    let src = "<?php
class E {}
class C {
    private E|null $type = null;
    public function getType(): E|null
    {
        return $this->type;
    }
    public function setType(E $type): static
    {
        $this->type = $type;
        return $this;
    }
}
";
    let fa = php(src);
    let sp = crate::model::file_analysis::Span { start: tree_sitter::Point { row: 6, column: 15 }, end: tree_sitter::Point { row: 6, column: 26 } };
    assert_eq!(
        fa.expr_type_at_span(sp, None),
        Some(InferredType::Optional(Box::new(InferredType::ClassName("E".into()))))
    );
}

/// A parameter's declared type is checked when the call binds it, so it
/// bounds the local on entry only: a later write retypes it, and a guard
/// narrows within it. A property's declared type bounds the member for its
/// life.
#[cfg(feature = "php")]
#[test]
fn a_parameter_is_bounded_on_entry_and_a_property_for_life() {
    use crate::model::file_analysis::InferredType as T;
    let fa = php("<?php
class Logger { function log() {} }
class FileLogger extends Logger { function rotate() {} }
class Svc {
    private ?Logger $l = null;
    function __construct() { $this->l = new FileLogger(); }
    function f() { $x = $this->l; return $x; }
}
function g(int $n) { $n = \"s\"; return $n; }
function h(Logger $q) { $q = mk(); return $q; }
function k(Logger $q) { return $q; }
function m(Logger $q) { if ($q instanceof FileLogger) { return $q; } return $q; }
");
    let at = |v: &str, row, column| fa.inferred_type_via_bag(v, tree_sitter::Point { row, column });
    let logger = || T::ClassName("Logger".into());
    // A member reads the join of its writes where it fits the declaration
    // and says more, as at least those: a write elsewhere is unseen.
    let file_logger = || T::ClassName(ObjectOf::exactly("FileLogger"));
    assert_eq!(
        at("x", 6, 42),
        Some(T::Open(Box::new(file_logger()), Beside::Anything)),
        "a member reads its writes, opened, within its declaration"
    );
    assert_eq!(at("n", 8, 39), Some(T::text("s")), "a write retires an entry bound");
    assert_ne!(at("q", 9, 43), Some(logger()), "even an untyped one");
    assert_eq!(at("q", 10, 32), Some(logger()), "unwritten, the parameter holds its declared type");
    assert_eq!(at("q", 11, 64), Some(T::ClassName("FileLogger".into())), "a guard narrows within the bound");
}

/// A property's default says what one write left, so it never takes from the
/// declaration: `null` in a nullable one, or a value of one arm of a union,
/// leaves every arm declared. A write sharpens the arm it lands on alone. A
/// static one is opened besides, for the writes out of sight.
#[cfg(feature = "php")]
#[test]
fn a_property_default_leaves_every_declared_arm() {
    for (member, read, holds) in [
        ("public ?Usr $p = null;", "$this->p", "Usr|null"),
        ("public Usr|null $p = null;", "$this->p", "Usr|null"),
        ("public static ?Usr $p = null;", "self::$p", "Usr|…"),
        ("public ?Usr $p; function w() { $this->p = null; }", "$this->p", "Usr|null"),
        ("public int|Usr $p = 3;", "$this->p", "int|float|Usr"),
        ("public int|Usr|null $p = null;", "$this->p", "int|float|Usr|null"),
        ("public int|Usr $p = 3; function w() { $this->p = new Admin(); }", "$this->p", "int|float|Admin|…"),
    ] {
        let src = format!("<?php\nclass Usr {{}}\nclass Admin extends Usr {{}}\nclass H {{ {member} function f() {{ return {read}; }} }}\n");
        let fa = php(&src);
        let held = fa.sub_return_type_at_arity("f", Some(0)).expect(member);
        assert_eq!(fa.render_type(&held), holds, "{member}");
    }
}

/// Goto-def on a method called through such a property lands on the declared
/// class, by an object, by the class and through a subclass alike.
#[cfg(feature = "php")]
#[test]
fn a_call_through_a_null_default_property_finds_its_method() {
    let src = "<?php
class Usr { function last() {} }
class H { public static ?Usr $n = null; public ?Usr $inst = null; function g() { $this->inst->last(); } }
class K extends H { function g() { static::$n->last(); } }
function f() { H::$n->last(); }
function i(H $h) { $h->inst->last(); }
";
    let ws = Workspace::new(&[("/fake/a.php", src)]);
    for call in ["$this->inst->last", "static::$n->last", "H::$n->last", "$h->inst->last"] {
        assert_eq!(ws.defs("a.php", call, call.len() - 1), [("a.php".to_string(), 1, 21)], "{call}");
    }
}

/// What a parameter takes is its declaration, asked where the call binds it:
/// a rebinding in the body moves what the body holds, not what callers pass.
#[cfg(feature = "php")]
#[test]
fn a_parameter_takes_its_declared_type_whatever_the_body_rebinds() {
    use crate::model::file_analysis::{InferredType as T, ParamInfo, SymKind};
    let src = "<?php
function load(string $p) { $p = realpath($p); return file($p); }
";
    let fa = php(src);
    let token = at(src, "$p)", 1);
    let decl = fa.symbols().iter().find(|s| s.kind == SymKind::Variable && s.selection_span.start == token);
    assert!(decl.is_some(), "the parameter's declaration sits at its token");
    let param = ParamInfo { name: "p".into(), default: None, pass: crate::model::file_analysis::ParamPass::Positional, key: None, invocant: crate::model::file_analysis::Invocant::No, binding_site: Some(token) };
    assert_eq!(fa.param_declared_type(&param, None), Some(T::String));
    assert_ne!(fa.inferred_type_via_bag("p", at(src, "return", 0)), Some(T::String), "the body holds the rebinding");
}

/// A guard on a class the declared type decidedly does not cover proves a
/// value that is both, so both classes' members dispatch inside it.
#[cfg(feature = "php")]
#[test]
fn a_guard_outside_the_declared_type_reads_as_both() {
    let src = "<?php
interface Sized { function count(); }
interface Logger { function info($m); }
function f(Sized $c) {
    if ($c instanceof Logger) { $c->count(); $c->info(''); }
}
";
    let fa = php(src);
    let t = fa.inferred_type_via_bag("c", at(src, "$c->count", 0)).expect("a type inside the guard");
    assert_eq!(crate::model::file_analysis::format_inferred_type(&t), "Logger&Sized");
}

/// A guard naming a class nothing here declares is undecided, whether the
/// bound is a class, a nullable one or a union: the class may well
/// implement it, so the guard's class stands.
#[cfg(feature = "php")]
#[test]
fn a_guard_on_an_unseen_class_stands_under_a_nullable_bound() {
    let src = "<?php
interface Shape { function area(); }
function f(?Shape $c) {
    if ($c instanceof Square) { $c->side(); }
}
";
    let fa = php(src);
    let t = fa.inferred_type_via_bag("c", at(src, "$c->side", 0)).expect("a type inside the guard");
    assert_eq!(t, crate::model::file_analysis::InferredType::ClassName("Square".into()));
}

/// A body stops only where something in it may throw, so a catch starts
/// from the writes something that may throw follows; only the paths that
/// complete go on past a `finally`.
#[cfg(feature = "php")]
#[test]
fn php_a_try_unwinds_only_where_it_may_throw() {
    use crate::model::file_analysis::InferredType as T;
    let src = "<?php
class A {}
class B {}
class C {}
function f($c) {
    $x = new A();
    try { $x = new B(); } catch (Exception $e) { $u = $x; }
    $y = new A();
    try { $y = new B(); g(); } finally { if ($c) { $y = new C(); } }
    $w = $y;
}
";
    let fa = php(src);
    let two = |a: &str, b: &str| crate::model::file_analysis::join_all(&[a, b].map(|c| T::ClassName(ObjectOf::exactly(c))), &crate::model::file_analysis::Unordered);
    let at = |n: &str, row, column| fa.inferred_type_via_bag(n, tree_sitter::Point { row, column });
    assert_eq!(at("x", 6, 54), Some(T::ClassName(ObjectOf::exactly("A"))), "the construction is the write's own right side");
    assert_eq!(at("y", 9, 9), two("B", "C"), "the entry value only unwinds through the finally");
}

/// A resident copy keeps its package table and drops its symbols, and a
/// member resolution asks every candidate file of a class for its flavor:
/// the answer has to survive the strip, or each question costs a decode.
#[cfg(feature = "php")]
#[test]
fn a_stripped_copy_still_answers_its_classes_flavors() {
    use crate::model::file_analysis::{Residency, SymbolFlags};
    let mut fa = php(
        "<?php\nnamespace App;\ninterface Shape {}\ntrait Draws {}\nabstract class Base {}\nclass Plain {}\n",
    );
    let flavors = |fa: &FileAnalysis| {
        [
            fa.declares_class_with("App\\Shape", SymbolFlags::INTERFACE),
            fa.declares_class_with("App\\Draws", SymbolFlags::TRAIT),
            fa.declares_class_with("App\\Shape", SymbolFlags::TRAIT),
            fa.declares_class_with("App\\Base", SymbolFlags::INTERFACE),
            fa.declares_class_with("App\\Plain", SymbolFlags::INTERFACE),
        ]
    };
    assert_eq!(flavors(&fa), [true, true, false, false, false]);
    fa.evict_to(Residency::Skeleton);
    assert!(fa.symbols_are_evicted());
    assert_eq!(flavors(&fa), [true, true, false, false, false]);
}

/// A named argument (`f(b: 2)`) is the key the callee's parameter `$b`
/// declares: goto-def lands on the parameter, and renaming the parameter
/// rewrites its reads and every label, a constructor's included.
#[cfg(feature = "php")]
#[test]
fn a_named_argument_is_its_parameter() {
    let src = "<?php
namespace App;
function f(int $a, int $b = 1) { return $b; }
f(1, b: 2);
class P {
    public function __construct(string $name) {}
    public function m(int $n) { return $n; }
}
(new P(name: 'x'))->m(n: 3);
";
    let fa = php(src);
    let lines: Vec<&str> = src.lines().collect();
    let at = |row: usize, needle: &str| tree_sitter::Point::new(row, lines[row].find(needle).unwrap());
    let def = fa.find_definition(at(3, "b:"), None).expect("label goes to its parameter");
    assert_eq!((def.start.row, def.start.column), (2, lines[2].find("$b").unwrap() + 1));
    let def = fa.find_definition(at(8, "name:"), None).expect("constructor label");
    assert_eq!(def.start.row, 5);
    let def = fa.find_definition(at(8, "n:"), None).expect("method label");
    assert_eq!(def.start.row, 6);

    let mut edits: Vec<(usize, usize)> = fa
        .rename_at(tree_sitter::Point::new(2, lines[2].find("$b").unwrap() + 1), "c")
        .expect("renames")
        .into_iter()
        .map(|(s, _)| (s.start.row, s.start.column))
        .collect();
    edits.sort();
    assert_eq!(
        edits,
        [(2, lines[2].find("$b").unwrap() + 1), (2, lines[2].rfind("$b").unwrap() + 1), (3, lines[3].find("b:").unwrap())]
    );
}

/// `self::` and `parent::` name the class the code is written in wherever
/// in its body that is: a constant's value and a property's default as much
/// as a method, and an anonymous class's own body rather than the method
/// around it.
#[cfg(feature = "php")]
#[test]
fn a_class_body_names_its_class_outside_its_methods() {
    let src = "<?php
namespace N;
class Base { const LOW = 1; }
class Box extends Base {
    const A = 2;
    const B = self::A;
    const C = parent::LOW;
    public $p = self::A . 'p';
    function f() {
        return new class { const A = 3; const D = self::A . 'd'; };
    }
}
";
    let ws = Workspace::new(&[("body.php", src)]);
    assert_eq!(ws.defs("body.php", "self::A;", 6), [site("body.php", 4, 10)]);
    assert_eq!(ws.defs("body.php", "parent::LOW", 8), [site("body.php", 2, 19)]);
    assert_eq!(ws.defs("body.php", "self::A . 'p'", 6), [site("body.php", 4, 10)]);
    assert_eq!(ws.defs("body.php", "self::A . 'd'", 6), [site("body.php", 9, 33)]);
}

const ENUMS: &str = "<?php
namespace Shop;
interface HasLabel { public function label(): string; }
trait Shouts { public function shout(): string { return 'x'; } }
/** Where an order stands. */
enum Status: string implements HasLabel {
    use Shouts;
    const START = self::Open;
    /** Not paid yet. */
    case Open = 'open';
    case Paid = 'paid';
    public function label(): string { return $this->shout(); }
}
class Order { public $status = Status::Paid; }
Status::Open;
Status::START;
$s = Status::Paid;
$s->label();
$t = Status::START;
$t->label();
$t->shout();
$o = new Order();
$o->status->label();
";

/// A case is a constant of its enum: `Status::Open` and `self::Open` reach
/// it, a rename rewrites each of them, and an enum's own `const` is one
/// beside it.
#[cfg(feature = "php")]
#[test]
fn an_enum_case_is_a_constant_of_its_enum() {
    let ws = Workspace::new(&[("enums.php", ENUMS)]);
    let open = site("enums.php", 9, 9);
    assert_eq!(ws.defs("enums.php", "Status::Open;", 8), [open.clone()]);
    assert_eq!(ws.defs("enums.php", "self::Open;", 6), [open.clone()]);
    assert_eq!(ws.defs("enums.php", "Status::START;", 8), [site("enums.php", 7, 10)]);
    assert_eq!(ws.renames("enums.php", "Open = 'open'", 0), [site("enums.php", 7, 24), open, site("enums.php", 14, 8)]);
}

/// A case holds an instance of its enum, so a call on it reaches the
/// enum's methods and those of the traits it uses, however the case got
/// there: written out, through a constant, or out of a property.
#[cfg(feature = "php")]
#[test]
fn an_enum_case_is_an_instance_of_its_enum() {
    let ws = Workspace::new(&[("enums.php", ENUMS)]);
    let label = [site("enums.php", 11, 20)];
    assert_eq!(ws.defs("enums.php", "$s->label", 4), label);
    assert_eq!(ws.defs("enums.php", "$t->label", 4), label);
    assert_eq!(ws.defs("enums.php", "$o->status->label", 12), label);
    assert_eq!(ws.defs("enums.php", "$t->shout", 4), [site("enums.php", 3, 31)]);
    let fa = php(ENUMS);
    let status = Some(InferredType::ClassName(ObjectOf::exactly("Shop\\Status")));
    assert_eq!(fa.inferred_type_via_bag("s", tree_sitter::Point { row: 17, column: 0 }), status);
    assert_eq!(fa.declared_parents("Shop\\Status"), ["Shop\\Shouts", "UnitEnum", "BackedEnum", "Shop\\HasLabel"]);
}

/// `Status::` lists the cases beside the enum's constants, and a case's
/// docblock documents it.
#[cfg(feature = "php")]
#[test]
fn an_enums_cases_are_completed_and_documented() {
    let listed = labels("<?php
enum Status { const START = self::Open; case Open; case Paid; }
Status::|");
    assert_eq!(listed, ["Open", "Paid", "START", "class"]);
    let fa = php(ENUMS);
    let doc = |n: &str| fa.symbols().iter().find(|s| s.name == n).and_then(|s| s.doc().map(str::to_string));
    assert_eq!(doc("Open").as_deref(), Some("Not paid yet."));
    assert_eq!(doc("Shop\\Status").as_deref(), Some("Where an order stands."));
}

/// What PHP says of every enum and every class with a `__toString`, in the
/// words its own files use.
#[cfg(feature = "php")]
const PHP_ENUMS: &str = "<?php
interface UnitEnum {
    public readonly string $name;
    public static function cases(): array;
}
interface BackedEnum extends UnitEnum {
    public readonly int|string $value;
    public static function from(int|string $value): static;
    public static function tryFrom(int|string $value): ?static;
}
interface Stringable { public function __toString(): string; }
";

/// `cases()`, `from()` and `tryFrom()` are PHP's, found through the parents
/// it gives an enum; a pure enum has only the first. `->value` is of the
/// type the enum says its cases are stored as. It can't be renamed,
/// where the enum's own names can.
#[cfg(feature = "php")]
#[test]
fn an_enum_has_the_members_php_gives_it() {
    use crate::model::file_analysis::InferredType as T;
    const APP: &str = "<?php
namespace App;
enum Status: string { case Open = 'o'; function label(): string { return $this->value; } }
enum Suit { case Hearts; }
class Tag { function __tostring() { return ''; } }
Status::from('o')->label();
Status::cases();
Status::Open->value;
Suit::cases();
Suit::from('x');
";
    let w = Workspace::new(&[("/w/core.php", PHP_ENUMS), ("/w/app.php", APP)]);
    assert_eq!(w.defs("app.php", "from('o')", 0), [site("core.php", 7, 27)]);
    assert_eq!(w.defs("app.php", "label();", 0), [site("app.php", 2, 48)]);
    assert_eq!(w.defs("app.php", "cases();\nStatus", 0), [site("core.php", 3, 27)]);
    assert_eq!(w.defs("app.php", "cases();\nSuit", 0), [site("core.php", 3, 27)]);
    assert_eq!(w.defs("app.php", "from('x')", 0), []);
    assert_eq!(w.defs("app.php", "value;\n", 0), [site("app.php", 2, 13)]);
    assert_eq!(w.ask("app.php", "value;\n", 0, |cs| cs.rename_edits("renamed").unwrap_err()), "`value` is a name the language gives, so it can't be renamed");
    let fa = w.idx.workspace_file_for_test(std::path::Path::new("/w/app.php")).unwrap();
    assert_eq!(fa.find_method_return_type("App\\Status", "from", Some(&w.idx), None), Some(T::ClassName("App\\Status".into())));
    assert_eq!(fa.find_method_return_type("App\\Status", "label", Some(&w.idx), None), Some(T::String));
    let parents = |c: &str| fa.declared_parents(c).to_vec();
    assert_eq!(parents("App\\Status"), ["UnitEnum", "BackedEnum"]);
    assert_eq!(parents("App\\Suit"), ["UnitEnum"]);
    assert_eq!(parents("App\\Tag"), ["Stringable"]);
}

/// An enum is a class, so its static method's labels are its parameters;
/// an attribute constructs its class, so its labels are the constructor's.
#[cfg(feature = "php")]
#[test]
fn enum_methods_and_attributes_take_their_labels() {
    let src = "<?php
enum E { case X; static function m(int $timeout) {} }
E::m(timeout: 1);
#[Attribute] class Route { function __construct(string $path) {} }
#[Route(path: '/x')]
function h() {}
";
    let fa = php(src);
    let lines: Vec<&str> = src.lines().collect();
    let at = |row: usize, needle: &str| tree_sitter::Point::new(row, lines[row].find(needle).unwrap());
    let def = fa.find_definition(at(2, "timeout:"), None).expect("enum method label");
    assert_eq!((def.start.row, def.start.column), (1, lines[1].find("$timeout").unwrap() + 1));
    let def = fa.find_definition(at(4, "path:"), None).expect("attribute label");
    assert_eq!((def.start.row, def.start.column), (3, lines[3].find("$path").unwrap() + 1));
}

/// A promoted constructor parameter (`private int $x`) declares three
/// things at one token: the property, the constructor's local, and the key
/// a call passes (`new P(x: 1)`). They are one name: a rename from any of
/// them, a `$this->x` read or a label rewrites all of them.
#[cfg(feature = "php")]
#[test]
fn a_promoted_parameter_is_its_property_and_its_label() {
    let src = "<?php
class P {
    public function __construct(private int $x) { echo $x; }
    public function get() { return $this->x; }
}
$p = new P(x: 1);
";
    let fa = php(src);
    let lines: Vec<&str> = src.lines().collect();
    let at = |row: usize, needle: &str| tree_sitter::Point::new(row, lines[row].find(needle).unwrap());
    let xs: Vec<SymKind> = fa.symbols().iter().filter(|s| s.name == "x").map(|s| s.kind).collect();
    assert_eq!(xs.len(), 3, "property, local and key: {xs:?}");
    let def = fa.find_definition(at(5, "x:"), None).expect("label goes to the parameter");
    assert_eq!(def.start.row, 2);
    let want = [
        (2, lines[2].find("$x").unwrap() + 1),
        (2, lines[2].rfind("$x").unwrap() + 1),
        (3, lines[3].find("x;").unwrap()),
        (5, lines[5].find("x:").unwrap()),
    ];
    for from in [at(2, "x)"), at(3, "x;"), at(5, "x:"), tree_sitter::Point::new(2, lines[2].rfind("$x").unwrap() + 1)] {
        let mut edits: Vec<(usize, usize)> =
            fa.rename_at(from, "y").expect("renames").into_iter().map(|(s, _)| (s.start.row, s.start.column)).collect();
        edits.sort();
        edits.dedup();
        assert_eq!(edits, want, "from {from:?}");
    }
}

/// A PHP parameter is reached by place or by name, a variadic takes what is
/// left of both, and a default is the value written.
#[cfg(feature = "php")]
#[test]
fn a_php_callable_states_its_parameters() {
    use crate::model::file_analysis::{ParamPass, SymbolDetail};
    let fa = php("<?php\nclass P { function __construct(private int $x = 1, $y, ...$r) {} }\n");
    let c = fa.symbols().iter().find(|s| s.name == "__construct").unwrap();
    let SymbolDetail::Sub { params, .. } = &c.detail else { panic!("{:?}", c.detail) };
    let got: Vec<(&str, ParamPass, Option<&str>, Option<&str>)> =
        params.iter().map(|p| (p.name.as_str(), p.pass, p.key.as_deref(), p.default.as_deref())).collect();
    assert_eq!(
        got,
        [
            ("$x", ParamPass::Either, Some("x"), Some("1")),
            ("$y", ParamPass::Either, Some("y"), None),
            ("...$r", ParamPass::Rest, None, None),
        ]
    );
}

/// A named argument fills no place: the call passes it under its name, and
/// the places it counts are the unnamed ones.
#[cfg(feature = "php")]
#[test]
fn a_named_argument_fills_no_place() {
    use crate::model::witnesses::{CallArg, Callee, WitnessPayload};
    let fa = php("<?php\nfunction f($a, $b = 1, $c = 2) { return $a; }\nf(1, c: 3);\n");
    let args: Vec<Option<&str>> = fa
        .witnesses
        .all()
        .iter()
        .find_map(|w| match &w.payload {
            WitnessPayload::Invoke { callee: Callee::Function { name, .. }, args: Some(args), .. } if name == "f" => Some(
                args.iter()
                    .map(|a| match a {
                        CallArg::Named { key, .. } => Some(key.as_str()),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => None,
        })
        .expect("the call's invoke");
    assert_eq!(args, [None, Some("c")]);
    let call = fa.refs().iter().find(|r| r.target_name == "f" && r.span.start.row == 2).unwrap();
    assert_eq!(call.arg_count, Some(1), "one place");
}

/// A bare word written as a call's argument may be a label: completion
/// offers the callee's parameters as `name: ` (the ones not yet passed),
/// alongside the names in scope. A value after a label is no label.
#[cfg(feature = "php")]
#[test]
fn a_call_argument_completes_the_callees_labels() {
    let labels = |src: &str| -> Vec<(String, Option<String>)> {
        completion_items(src)
            .into_iter()
            .filter(|i| i.label.ends_with(':'))
            .map(|i| (i.label, i.insert_text))
            .collect()
    };
    let decl = "<?php\nfunction connect(string $host, int $timeout = 30, bool $retry = false) {}\n";
    let at = |call: &str| format!("{}{}", decl, call);
    assert_eq!(
        labels(&at("connect(ti|);\n")),
        vec![
            ("host:".to_string(), Some("host: ".to_string())),
            ("retry:".to_string(), Some("retry: ".to_string())),
            ("timeout:".to_string(), Some("timeout: ".to_string())),
        ],
    );
    let passed = labels(&at("connect(host: 'h', |);\n"));
    assert_eq!(passed.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(), ["retry:", "timeout:"]);
    // The names in scope still answer the same word.
    assert!(completion_items(&at("connect(|);\n")).iter().any(|i| i.label == "connect"));
    assert!(labels(&at("connect(timeout: |);\n")).is_empty());
    assert!(labels(&at("connect($x + |);\n")).is_empty());
    // A method's labels, through the receiver's class.
    let method = "<?php\nclass Db { function open(string $dsn, int $timeout = 0) {} }\n$db = new Db();\n$db->open(|);\n";
    assert_eq!(labels(method).iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(), ["dsn:", "timeout:"]);
}

/// A construction's labels are its constructor's parameters, promoted
/// ones included, in this file or another.
#[cfg(feature = "php")]
#[test]
fn a_construction_completes_its_constructors_labels() {
    let labels = |src: &str| -> Vec<String> {
        completion_items(src).into_iter().map(|i| i.label).filter(|l| l.ends_with(':')).collect()
    };
    let src = "<?php\nclass Point { function __construct(public int $x, private int $y = 0) {} }\n$p = new Point(y: 1, |);\n";
    assert_eq!(labels(src), ["x:"]);
}

/// A closure is a callable written as a value: a call through the variable
/// holding it (`$g(b: 2)`) passes keys of the closure's own parameters, so
/// goto-def on a label lands on the parameter and the parameter's
/// references reach the label, an arrow function's alike.
#[cfg(feature = "php")]
#[test]
fn a_closure_called_through_its_variable_takes_its_keys() {
    let src = "<?php
$g = function (int $a, int $b = 1) { return $b; };
$g(1, b: 2);
$h = fn($limit) => $limit;
$h(limit: 3);
";
    let fa = php(src);
    let lines: Vec<&str> = src.lines().collect();
    let at = |row: usize, needle: &str| tree_sitter::Point::new(row, lines[row].find(needle).unwrap());
    let def = fa.find_definition(at(2, "b:"), None).expect("label goes to the closure's parameter");
    assert_eq!((def.start.row, def.start.column), (1, lines[1].find("$b").unwrap() + 1));
    let def = fa.find_definition(at(4, "limit:"), None).expect("arrow function label");
    assert_eq!((def.start.row, def.start.column), (3, lines[3].find("$limit").unwrap() + 1));
    let mut edits: Vec<(usize, usize)> = fa
        .rename_at(tree_sitter::Point::new(1, lines[1].find("$b").unwrap() + 1), "c")
        .expect("renames")
        .into_iter()
        .map(|(s, _)| (s.start.row, s.start.column))
        .collect();
    edits.sort();
    assert_eq!(
        edits,
        [(1, lines[1].find("$b").unwrap() + 1), (1, lines[1].rfind("$b").unwrap() + 1), (2, lines[2].find("b:").unwrap())]
    );
}

/// A call the user has not closed completes the labels it would have
/// closed: the cursor reparse closes the innermost open bracket, and the
/// callee is read on the finished buffer where the written one left none.
#[cfg(feature = "php")]
#[test]
fn an_unclosed_call_completes_its_labels() {
    let decl = "<?php\nfunction connect(string $host, int $timeout = 30, bool $retry = false) {}\nfunction pick(int $n) {}\n";
    let labels = |body: &str| -> Vec<String> {
        let mut l: Vec<String> =
            completion_items(&format!("{decl}{body}")).into_iter().map(|i| i.label).filter(|l| l.ends_with(':')).collect();
        l.sort();
        l
    };
    let all = ["host:", "retry:", "timeout:"];
    for (body, want) in [
        ("connect(ti|", &all[..]),
        ("connect(host: 'h', |", &["retry:", "timeout:"][..]),
        ("connect(host: 'h', |\n$x = 2;\n", &["retry:", "timeout:"]),
        ("function h() {\n    $y = connect(host: 'h', |\n    return $y;\n}\n", &["retry:", "timeout:"]),
        ("connect(host: pick(|", &["n:"]),
        ("connect(host: pick(|\n$x = 2;\n", &["n:"]),
        ("connect([1, 2], |", &all),
        ("$z = [connect(|", &all),
        ("connect([1, |", &[]),
        ("connect(host: (|", &[]),
        ("connect(ho|, retry: true);\n", &["host:", "timeout:"]),
        ("connect(pick(|, retry: true);\n", &["n:"]),
        ("if (connect(|\n) {\n}\n", &all),
    ] {
        assert_eq!(labels(body), want, "{body:?}");
    }
}

/// The finished buffer is analyzed for a label only where the written
/// buffer's analysis has no call to read.
#[cfg(feature = "php")]
#[test]
fn a_label_reads_the_finished_buffer_only_where_the_written_one_has_no_call() {
    let driver = crate::build::language_driver::LanguageRegistry::compiled().for_path(std::path::Path::new("t.php")).unwrap();
    let decl = "<?php\nfunction connect(string $host, int $timeout = 30) {}\n";
    let ask = |body: &str| {
        let marked = format!("{decl}{body}");
        let cursor = marked.find('|').unwrap();
        let src = marked.replacen('|', "", 1);
        let fa = driver.analyze(&src);
        let mut parser = driver.make_parser();
        let tree = parser.parse(&src, None).unwrap();
        let analyzed = std::cell::Cell::new(0);
        let completed = |patched: &str| {
            analyzed.set(analyzed.get() + 1);
            driver.analyze(patched)
        };
        let sp = crate::build::cursor_sentinel::sentinel_parse(&mut parser, &php_pack(), &src, &tree, cursor).unwrap();
        let labels = crate::build::cursor_sentinel::call_labels(&sp, &php_pack(), &fa, None, &completed, None).unwrap();
        (labels.len(), analyzed.get())
    };
    assert_eq!(ask("connect(|"), (2, 1));
    assert_eq!(ask("connect(ho|, timeout: 1);\n"), (1, 0));
}

/// An open document holds the callee its unclosed call resolved through
/// the finished buffer: typing the call's arguments analyzes the finished
/// buffer once and answers as a fresh analysis would, and an edit before the
/// callee or after the cursor resolves it again.
#[cfg(feature = "php")]
#[test]
fn an_unclosed_call_holds_its_callee_across_keystrokes() {
    let driver = crate::build::language_driver::LanguageRegistry::compiled().for_path(std::path::Path::new("t.php")).unwrap();
    let held = crate::build::cursor_sentinel::DocCursor::default();
    let decl = "<?php\nfunction connect(string $host, int $timeout = 30) {}\nfunction pick(int $n) {}\n";
    let ask = |body: &str, held: Option<&crate::build::cursor_sentinel::DocCursor>| {
        let marked = format!("{decl}{body}");
        let cursor = marked.find('|').unwrap();
        let src = marked.replacen('|', "", 1);
        let fa = driver.analyze(&src);
        let mut parser = driver.make_parser();
        let tree = parser.parse(&src, None).unwrap();
        let analyzed = std::cell::Cell::new(0);
        let completed = |patched: &str| {
            analyzed.set(analyzed.get() + 1);
            driver.analyze(patched)
        };
        let sp = crate::build::cursor_sentinel::sentinel_parse(&mut parser, &php_pack(), &src, &tree, cursor).unwrap();
        let mut labels: Vec<String> = crate::build::cursor_sentinel::call_labels(&sp, &php_pack(), &fa, None, &completed, held)
            .unwrap()
            .into_iter()
            .map(|c| c.label)
            .collect();
        labels.sort();
        (labels, analyzed.get())
    };
    let (mut fresh_analyses, mut held_analyses) = (0, 0);
    for body in ["connect(|", "connect(h|", "connect(host: 'h', |", "connect(host: 'h', ti|"] {
        let (fresh, analyzed) = ask(body, None);
        let (labels, analyzed_held) = ask(body, Some(&held));
        assert_eq!(labels, fresh, "{body:?}");
        fresh_analyses += analyzed;
        held_analyses += analyzed_held;
    }
    assert_eq!((fresh_analyses, held_analyses), (4, 1));
    assert_eq!(ask("connect(host: 'h', |\n// edited\n", Some(&held)), (vec!["timeout:".to_string()], 1), "an edit after the cursor");
    assert_eq!(ask("pick(|\n// edited\n", Some(&held)), (vec!["n:".to_string()], 1), "another callee");
}

/// The written buffer's unclosed call can swallow the rest of the file,
/// the callee's declaration with it: a call by name alone is no answer,
/// and the finished buffer's analysis names the declaration.
#[cfg(feature = "php")]
#[test]
fn an_unclosed_call_before_its_callees_declaration_completes_its_labels() {
    let src = "<?php\nclass B {\n  public function where($column) {\n    $this->orderBy(column: 'id', |\n    return $this;\n  }\n  public function orderBy($column, $direction = 'asc') { return $this; }\n}\n";
    let labels: Vec<String> = completion_items(src).into_iter().map(|i| i.label).filter(|l| l.ends_with(':')).collect();
    assert_eq!(labels, ["direction:"]);
}

/// A subject tested for its own truth holds a value where it is true; a
/// false one may be `0` or `''`, so the test proves nothing where it fails.
#[cfg(feature = "php")]
#[test]
fn a_true_subject_holds_a_value() {
    let src = "<?php
class Foo {}
function f(?Foo $x, ?Foo $y) {
    if ($x) { $one = 1; } else { $two = 2; }
    if (!$y || $x) { return; }
    $three = 3;
    $z = $x ? 4 : 5;
}
";
    let fa = php(src);
    let var = |name, needle| fa.inferred_type_via_bag(name, at(src, needle, 0));
    let foo = Some(InferredType::ClassName("Foo".into()));
    let maybe_foo = Some(InferredType::Optional(Box::new(InferredType::ClassName("Foo".into()))));
    assert_eq!(var("x", "$one"), foo);
    assert_eq!(var("x", "$two"), maybe_foo, "a false value may be set");
    assert_eq!(var("y", "$three"), foo, "past `!$y || …` leaving, $y is true");
    assert_eq!(var("x", "4 :"), foo);
    assert_eq!(var("x", "5;"), maybe_foo);
}

/// PHP writes a list, a tuple, a map and a shape in its own words.
#[cfg(feature = "php")]
#[test]
fn containers_display_in_phps_words() {
    use crate::model::file_analysis::{Held, InferredType as T, KeyRest, ListForm, Seq, SharedKeys};
    let fa = php("<?php\n");
    let held = |t: T| Held::new(t);
    let list = T::Sequence(Seq::new(vec![], vec![held(T::Numeric)], ListForm::Ref, false));
    assert_eq!(fa.render_type(&list), "list<int|float>");
    let tuple = T::Sequence(Seq::new(vec![held(T::Numeric), held(T::String)], vec![], ListForm::Ref, true));
    assert_eq!(fa.render_type(&tuple), "array{int|float, string}");
    let map = T::HashWithKeys {
        keys: SharedKeys::new(vec![]),
        rest: Some(KeyRest { key: held(T::String), value: held(T::Numeric) }),
        form: ListForm::Ref, made: false,
    };
    assert_eq!(fa.render_type(&map), "array<string, int|float>");
    let shape = T::HashWithKeys {
        keys: SharedKeys::new(vec![("id".to_string(), Some(held(T::Numeric)))]),
        rest: None,
        form: ListForm::Ref, made: true,
    };
    assert_eq!(fa.render_type(&shape), "array{id: int|float}");
}

/// `Box<Dog>` in a comment says more than the `Box` the code declares, on
/// whatever it documents.
#[cfg(feature = "php")]
#[test]
fn a_comment_fills_in_the_arguments_of_a_declared_class() {
    const LIB: &str = r#"<?php
class Dog {}
/** @template T */
class Box { /** @return T */ public function get() {} }
/** @extends Box<Dog> */
class Kennel extends Box {}
class Owner {
/** @var Box<Dog> */
public Box $one;
/** @var Box<Dog>|null */
public ?Box $maybe;
/** @var Box<Dog> */
public Dog $wrong;
/** @return Box<Dog> */
public function made(): Box { return unknown(); }
/** @return Box<Dog> */
public function kennel(): Kennel { return unknown(); }
}
"#;
    const USE: &str = r#"<?php
/** @param Box<Dog> $box */
function takes(Box $box) {
$it = $box;
$it = $box->get();
}
$o = new Owner;
$it = $o->one;
$it = $o->maybe;
$it = $o->wrong;
$it = $o->made();
$it = $o->kennel();
/** @var Box<Dog> $new */
$new = new Box;
$it = $new;
"#;
    let ws = Workspace::new(&[("/w/Lib.php", LIB), ("/w/Use.php", USE)]);
    assert_eq!(ws.held("Use.php"), ["Box<Dog>", "Dog", "Box<Dog>", "Box<Dog>|null", "Dog", "Box<Dog>", "Kennel", "Box<Dog>"]);
}

/// An `array` is a map, an `iterable` one or an object a loop walks; a
/// nullable one is optional.
#[cfg(feature = "php")]
#[test]
fn a_declared_array_is_a_map() {
    let src = "<?php\nfunction f(array $a, ?array $b, iterable $c) {\n    return 1;\n}\n";
    let fa = php(src);
    let body = tree_sitter::Point { row: 2, column: 4 };
    let shown = |v: &str| fa.inferred_type_via_bag(v, body).map(|t| fa.render_type(&t)).unwrap_or_default();
    assert_eq!(shown("a"), "array");
    assert_eq!(shown("b"), "array|null");
    assert_eq!(shown("c"), "array|Traversable");
}

/// No object is exactly of an interface, so a method that returns its own
/// object gives one of the interface or a class below it, beside the class
/// here that implements it.
#[cfg(feature = "php")]
#[test]
fn a_method_an_interface_declares_runs_on_no_exact_interface() {
    use crate::model::file_analysis::ObjectOf;
    let ws = Workspace::new(&[
        ("/w/Lib.php", r#"<?php
interface Base { /** @return static */ function partial(); }
interface Double extends Base {}
class Made implements Double { function partial() { return $this; } }
class Lib { static function mock(): Double { return new Made; } }
"#),
        ("/w/Use.php", "<?php
function f() {
$it = Lib::mock()->partial();
}
"),
    ]);
    let fa = ws.idx.workspace_file_for_test(std::path::Path::new("/w/Use.php")).unwrap();
    let seen = crate::index::resolve::origin_scope(&ws.idx, &fa, None);
    let held = fa.variable_type_whole("it", crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(2, 30)), Some(&seen));
    assert_eq!(held, Some(InferredType::ClassName(ObjectOf::from("Double"))), "it covers the `Made` beside it");
}

/// The arguments of `new class(…) {…}` are code of the method around it: its
/// `$this` and `self`, not the new class's.
#[cfg(feature = "php")]
#[test]
fn an_anonymous_classs_arguments_are_the_outer_methods_code() {
    let ws = Workspace::new(&[("/w/A.php", r#"<?php
class A {
    const K = 'k';
    function m() {
        return new class(
$it = $this,
$it = self::K
        ) {
            const K = 1;
            function n() {
$it = $this;
$it = self::K;
            }
        };
    }
}
"#)]);
    assert_eq!(ws.held("A.php"), ["A", "'k'", "class@anonymous:5:20", "int|float"]);
}

/// What a comment says an `iterable` holds is what a loop over it binds,
/// whichever of the two it is.
#[cfg(feature = "php")]
#[test]
fn a_loop_over_an_iterable_binds_what_it_holds() {
    let ws = Workspace::new(&[("/w/A.php", r#"<?php
class Dog {}
/**
 * @param iterable<string, Dog> $dogs
 * @param iterable<Dog> $more
 */
function each(iterable $dogs, iterable $more) {
foreach ($dogs as $name => $dog) {
$it = $name;
$it = $dog;
}
foreach ($more as $dog) {
$it = $dog;
}
}
"#)]);
    assert_eq!(ws.held("A.php"), ["string", "Dog", "Dog"]);
}

/// A loop over an array with named keys binds each of its values, whether the
/// array is written there, built in a loop or returned.
#[cfg(feature = "php")]
#[test]
fn a_loop_over_a_map_binds_its_values() {
    let fa = php("<?php
function a() { $m = ['k' => 1]; foreach ($m as $x) { return $x; } }
function b(array $ys) { $r = []; foreach ($ys as $y) { $r['k'] = 's'; } foreach ($r as $x) { return $x; } }
function g($c) { if ($c) { return [2]; } return ['k' => 's']; }
function e($c) { foreach (g($c) as $x) { return $x; } }
function n($c) { foreach ([['k' => 1]] as $m) { foreach ($m as $x) { return $x; } } }
");
    let ret = |name: &str| fa.sub_return_type_at_arity(name, None).map(|t| fa.render_type(&t)).unwrap_or_default();
    assert_eq!(["a", "b", "e", "n"].map(ret), ["int|float", "'s'", "int|float|'s'", "int|float"]);
}

/// A letter of a string is a string.
#[cfg(feature = "php")]
#[test]
fn a_letter_of_a_string_is_a_string() {
    let fa = php("<?php
function a() { $s = 'abc'; return $s[0]; }
function b(string $s) { return $s[2]; }
");
    let ret = |name: &str| fa.sub_return_type_at_arity(name, None).map(|t| fa.render_type(&t)).unwrap_or_default();
    assert_eq!(["a", "b"].map(ret), ["string"; 2]);
}

/// A `foreach` value holds an element of what it iterates, its key a key.
#[cfg(feature = "php")]
#[test]
fn a_foreach_binds_elements_and_keys() {
    let src = "<?php
class Clock { function tick() {} }
function f(Clock ...$clocks) {
    foreach ($clocks as $c) {
        $c;
    }
    foreach ($clocks as $i => $d) {
        $d;
    }
}
";
    let fa = php(src);
    let shown = |v: &str, row, column| {
        fa.inferred_type_via_bag(v, tree_sitter::Point { row, column }).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    assert_eq!(shown("c", 4, 8), "Clock");
    assert_eq!(shown("d", 7, 8), "Clock");
    assert_eq!(shown("i", 7, 8), "int|float");
}

#[cfg(feature = "php")]
#[test]
fn a_foreach_reads_the_iteration_protocol() {
    let src = "<?php
class Item {}
class Cursor { function current(): Item {} }
class Bag implements IteratorAggregate { function getIterator(): Cursor {} }
function f(Bag $b, Cursor $c) {
    foreach ($b as $x) {
        $x;
    }
    foreach ($c as $y) {
        $y;
    }
}
";
    let fa = php(src);
    let shown = |v: &str, row, column| {
        fa.inferred_type_via_bag(v, tree_sitter::Point { row, column }).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    assert_eq!(shown("x", 6, 8), "Item");
    assert_eq!(shown("y", 9, 8), "Item");
}

#[cfg(feature = "php")]
#[test]
fn literals_have_shapes_and_subscripts_drill() {
    let src = "<?php
function f() {
    $a = [1, 'k' => 'x', 2];
    $x = $a[0];
    $y = $a['k'];
    $z = $a[1];
    $l = [1, 'two'];
    $w = $l[1];
    $e = [];
    $e;
}
";
    let fa = php(src);
    let shown = |v: &str| {
        fa.inferred_type_via_bag(v, tree_sitter::Point { row: 9, column: 4 }).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    assert_eq!(shown("x"), "int|float");
    assert_eq!(shown("y"), "'x'");
    assert_eq!(shown("z"), "int|float");
    assert_eq!(shown("w"), "'two'");
    assert_eq!(shown("a"), "array{0: int|float, 1: int|float, k: 'x'}");
    assert_eq!(shown("l"), "array{int|float, 'two'}");
    assert_eq!(shown("e"), "array{}");
}

#[cfg(feature = "php")]
#[test]
fn part_writes_are_deltas_joined_past_their_constructs() {
    let src = "<?php
function f($x, $k, $obj) {
    $c = ['host' => 'db'];
    $c['port'] = 5432;
    if ($x) { $c['host'] = new Item(); }
    $l = [1];
    $l[] = 'a';
    $q = [];
    foreach ($obj as $o) { $q[] = new Item(); }
    $m = ['a' => 1];
    $m[$k] = 'x';
    $n = [1, 2];
    array_push($n, 'z');
    array_shift($n);
    $r = ['a' => 1];
    $s = &$r;
    $t = ['a' => ['b' => 1]];
    $t['a']['c'] = 'x';
    $z = 0;
}
class Item {}
";
    let fa = php(src);
    let shown = |v: &str| {
        fa.inferred_type_via_bag(v, tree_sitter::Point { row: 18, column: 4 }).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    let got: Vec<String> = ["c", "l", "q", "m", "n", "r", "t"].iter().map(|v| shown(v)).collect();
    assert_eq!(got, ["array{host: Item|'db', port: int|float}", "array{int|float, 'a'}", "list<Item>", "array{a: int|float|'x', …}", "array{int|float, 'z'}", "array{a?: int|float|…, …}", "array{a: array{b: int|float, c: 'x'}}"]);
}

#[cfg(feature = "php")]
#[test]
fn a_part_write_through_a_property_grows_the_property() {
    let src = "<?php
class A {
    private array $opts = ['a' => 1];
    function set() { $this->opts['b'] = 'x'; }
    function get() { $o = $this->opts; return $o; }
}
";
    let fa = php(src);
    let shown = fa.inferred_type_via_bag("o", tree_sitter::Point { row: 4, column: 40 }).map(|t| fa.render_type(&t)).unwrap_or_default();
    // `set` may not have run: `b` is hoped for, and the declaration
    // leaves room for writes this file does not see, as a read out of
    // any property does. A write on a value that may be anything makes
    // what it wrote there too, so even `a` may be missing.
    assert_eq!(shown, "array{a?: int|float|…, b?: 'x'|…, …}|…");
}

/// The test proves a value the declaration takes, so what it ruled out stays
/// out once a key is written too: the null the test ruled out used to come back.
#[cfg(feature = "php")]
#[test]
fn a_null_test_on_a_union_with_an_array_rules_the_null_out() {
    let src = "<?php
class Foo {}
function f(Foo|array|null $x) {
    if ($x !== null) {
        $x['name'] = 'n';
        $y = $x;
        return $y;
    }
}
";
    let fa = php(src);
    let shown = fa.inferred_type_via_bag("y", tree_sitter::Point { row: 6, column: 8 }).map(|t| fa.render_type(&t)).unwrap_or_default();
    assert_eq!(shown, "Foo|array{name: 'n', …}");
}

/// A declaration with more than one choice shows what was written to the one
/// it lands on, as a declaration of that choice alone does.
#[cfg(feature = "php")]
#[test]
fn a_nullable_or_union_array_property_keeps_the_keys_written_to_it() {
    let src = "<?php
class A {
    private ?array $m = ['host' => 'x'];
    private array|int $e = ['host' => 'x'];
    function get() {
        $m = $this->m;
        $e = $this->e;
        $h = $this->m['host'];
        return $h;
    }
}
";
    let fa = php(src);
    let shown = |v: &str| {
        fa.inferred_type_via_bag(v, tree_sitter::Point { row: 8, column: 8 }).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    let got: Vec<String> = ["m", "e", "h"].iter().map(|v| shown(v)).collect();
    assert_eq!(got, ["array{host?: 'x'|…, …}|…", "int|float|array{host?: 'x'|…, …}|…", "'x'|…"]);
}

#[cfg(feature = "php")]
#[test]
fn list_edit_calls_are_deltas() {
    let src = "<?php
function f($xs) {
    $u = [1];
    array_unshift($u, 'a');
    $s = [1, 2];
    array_splice($s, 1, 0, ['x']);
    $o = [2, 'b'];
    sort($o);
    $z = 0;
}
";
    let fa = php(src);
    let shown = |v: &str| {
        fa.inferred_type_via_bag(v, tree_sitter::Point { row: 8, column: 4 }).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    let got: Vec<String> = ["u", "s", "o"].iter().map(|v| shown(v)).collect();
    assert_eq!(got, ["array{'a', int|float}", "Sequence<int|float, int|float|'x'…>", "array{int|float|'b', int|float|'b'}"]);
}

/// `array_splice` adds the values of the list it is given, and a value that is
/// no list as the one it is (php: `[1, 2]` becomes `[1, 'x', 2]` either way).
#[cfg(feature = "php")]
#[test]
fn array_splice_adds_the_values_of_a_list_or_the_one_value() {
    let src = "<?php
function f() {
    $more = ['x'];
    $a = [1, 2];
    array_splice($a, 1, 0, $more);
    $b = [1, 2];
    array_splice($b, 1, 0, 'x');
    $z = 0;
}
";
    let fa = php(src);
    let shown = |v: &str| {
        fa.inferred_type_via_bag(v, tree_sitter::Point { row: 7, column: 4 }).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    assert_eq!(["a", "b"].map(shown), ["Sequence<int|float, int|float|'x'…>"; 2]);
}

/// What stands before the offset stays; a computed one may be the front.
#[cfg(feature = "php")]
#[test]
fn array_splice_keeps_what_stands_before_its_offset() {
    let src = "<?php
function f($n) {
    $a = ['a', 1];
    array_splice($a, 1);
    $b = ['a', 1];
    array_splice($b, 1, 1);
    $c = ['a', 1];
    array_splice($c, $n, 1);
    $z = 0;
}
";
    let fa = php(src);
    let shown = |v: &str| {
        fa.inferred_type_via_bag(v, tree_sitter::Point { row: 8, column: 4 }).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    let got: Vec<String> = ["a", "b", "c"].iter().map(|v| shown(v)).collect();
    assert_eq!(got, ["Sequence<'a', int|float…>", "Sequence<'a', int|float…>", "list<int|float|'a'>"]);
}

/// `unset` takes the element out, as php does (php 8, run offline:
/// `['k' => 1]`, `['k' => 1, 'n' => []]`, `['k' => 1]`); a level above the
/// removed one is not made.
#[cfg(feature = "php")]
#[test]
fn unset_takes_the_element_out() {
    let src = "<?php
function f() {
    $a = ['k' => 1, 'n' => 2];
    unset($a['n']);
    $b = ['k' => 1, 'n' => ['m' => 2]];
    unset($b['n']['m']);
    $c = ['k' => 1];
    unset($c['n']['m']);
    $d = [1, 2, 3];
    unset($d[0]);
    $z = 0;
}
";
    let fa = php(src);
    let shown = |v: &str| {
        fa.inferred_type_via_bag(v, tree_sitter::Point { row: 10, column: 4 }).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    let got: Vec<String> = ["a", "b", "c", "d"].iter().map(|v| shown(v)).collect();
    assert_eq!(got, ["array{k: int|float}", "array{k: int|float, n: array}", "array{k: int|float}", "list<int|float|null>"]);
}

#[cfg(feature = "php")]
#[test]
fn a_constant_is_closed_and_a_property_read_open() {
    let src = "<?php
const FREE = ['a', 'b'];
define('DEF', ['a', 'b']);
class F {
    private const RX = [['a', 'b'], ['c', 'd']];
    const ONE = ['a', 'b'];
    private $bare = ['a', 'b'];
    private static $st = ['a', 'b'];
    private $m = ['k' => 1];
    function f() {
        foreach (self::RX as $rule) { $x = $rule; }
        $o = self::ONE; $s = self::$st; $b = $this->bare; $m = $this->m; $fr = FREE; $d = DEF;
        return $o;
    }
}
";
    let fa = php(src);
    let shown = |v: &str| {
        fa.inferred_type_via_bag(v, tree_sitter::Point { row: 12, column: 8 }).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    // No code writes a constant: what it declares is all it holds.
    const AB: &str = "array{'a', 'b'}";
    let closed: Vec<String> = ["x", "o", "fr", "d"].iter().map(|v| shown(v)).collect();
    assert_eq!(closed, ["array{'a'|'c', 'b'|'d'}", AB, AB, AB]);
    // The parts of a property's value are open, static or not, and an open
    // tuple ends as an open shape does; a static one is the class's, set
    // past whatever ran before, so the whole value is open too.
    let open: Vec<String> = ["s", "b", "m"].iter().map(|v| shown(v)).collect();
    assert_eq!(open, ["array{'a'|…, 'b'|…, …}|…", "array{'a'|…, 'b'|…, …}", "array{k?: int|float|…, …}"]);
}

/// A property's default is one write among those other files may make, so a
/// read is what the writes seen leave or anything; a declared type holds
/// whoever writes, and no code writes a constant.
#[cfg(feature = "php")]
#[test]
fn a_property_default_is_one_write_among_others() {
    use crate::model::file_analysis::InferredType as T;
    let ret = |member: &str, read: &str| {
        php(&format!("<?php\nclass C {{ {member}\nfunction f() {{ return {read}; }} }}\n")).sub_return_type_at_arity("f", Some(0))
    };
    let open = |t: T| Some(T::Open(Box::new(t), Beside::Anything));
    assert_eq!(ret("public $p = null;", "$this->p"), Some(T::Unknown), "null, or anything");
    assert_eq!(ret("public $p = '';", "$this->p"), open(T::text("")));
    assert_eq!(ret("public $p = 1;", "$this->p"), ret("public static $p = 1;", "self::$p"), "an instance property reads as a static one");
    assert_eq!(ret("function w() { $this->q = 1; }", "$this->q"), open(T::Numeric), "a property no declaration names");
    assert_eq!(ret("public int $p = 1;", "$this->p"), Some(T::Numeric), "a declared type");
    assert_eq!(ret("private $p = 1;", "$this->p"), Some(T::Numeric), "a private property, written by its own class");
    assert_eq!(ret("protected $p = 1;", "$this->p"), open(T::Numeric), "a subclass writes a protected one");
    assert_eq!(ret("const P = 1;", "self::P"), Some(T::Numeric), "a constant");
    let looped = php("<?php\nclass C { public $p = null;\nfunction f() { foreach ($this->p as $x) { return $x; } return 1; } }\n");
    assert_ne!(looped.sub_return_type_at_arity("f", Some(0)), Some(T::Never));
    assert_ne!(looped.inferred_type_via_bag("x", tree_sitter::Point { row: 2, column: 52 }), Some(T::Never), "the loop may run");
}

/// A property a child gives a default of its own holds that or what its
/// parent says, whichever file the parent is in; a default the parent's type
/// already covers adds nothing.
#[cfg(feature = "php")]
#[test]
fn a_childs_default_stands_beside_its_parents() {
    const PARENT: &str = "class Pet {}
class Dog extends Pet {}
class P {
  public string $rows = '';
  /** @var Pet */
  public $pet;
}
";
    const CHILD: &str = "class K extends P {
  public $rows = ['a' => 1];
  public $pet = new Dog;
  function rows() { return $this->rows; }
  function pet() { return $this->pet; }
}
$it = (new K)->rows();
$it = (new K)->pet();
";
    let one: &'static str = format!("<?php\n{PARENT}{CHILD}").leak();
    let (parent, child): (&'static str, &'static str) = (format!("<?php\n{PARENT}").leak(), format!("<?php\n{CHILD}").leak());
    let holds = ["array{a?: int|float|…, …}|''|…", "Pet"];
    assert_eq!(Workspace::new(&[("/w/K.php", one)]).held("/w/K.php"), holds);
    assert_eq!(Workspace::new(&[("/w/K.php", child), ("/w/P.php", parent)]).held("/w/K.php"), holds);
}

/// A parameter declared `&$x` is the caller's own variable: past the call it
/// holds what the body leaves in it, in one file and in two. One taken by
/// value leaves it as it was.
#[cfg(feature = "php")]
#[test]
fn a_call_leaves_what_its_body_puts_in_a_by_reference_parameter() {
    const TAKES: &str = "class Dog {}
class Cat {}
function fill(&$out) { $out = new Dog; }
function copy_of($out) { $out = new Dog; }
function either(&$out, $c) { if ($c) { $out = new Dog; return; } $out = 1; }
function maybe(&$out, $c) { if ($c) { $out = new Dog; } }
function second($a, &$out) { $out = $a; }
function reads(&$out) { return $out; }
function unknown(&$out) { $out = load(); }
function gives(&$out) { $out = new Dog; return new Cat; }
class Box {
  public function __construct(&$made) { $made = new Cat; }
  public function put(&$out) { $out = new Cat; }
  public static function make(&$out) { $out = new Dog; }
}
class SmallBox extends Box {}
";
    const CALLS: &str = "$x = 'text'; fill($x);
$it = $x;
$x = 'text'; copy_of($x);
$it = $x;
either($new, 1);
$it = $new;
$x = 'text'; maybe($x, 1);
$it = $x;
$x = 'text'; second(new Cat, $x);
$it = $x;
$x = 'text'; second(out: $x, a: 2);
$it = $x;
$x = 'text'; reads($x);
$it = $x;
$x = 'text'; unknown($x);
$it = $x;
$x = 'text'; (new SmallBox($made))->put($x);
$it = $x;
$it = $made;
$x = 'text'; Box::make($x);
$it = $x;
function inner() { $y = 'text'; if (fill($y)) { return $y; } return $y; }
$it = inner();
$x = 'text'; $x = gives($x);
$it = $x;
$x = 'text'; $x = gives(fill($x));
$it = $x;
$x = 'text'; $x = load($x);
$it = $x;
$x = 'text'; $f = fn() => fill($x);
$it = $x;
$x = 'text'; $f = function () use ($x) { fill($x); };
$it = $x;
$x = 'text'; $f = function () use (&$x) { fill($x); }; $f();
$it = $x;
";
    let holds = [
        "Dog", "'text'", "int|float|Dog", "Dog|'text'", "Cat", "int|float", "'text'", "unknown", "Cat", "Cat", "Dog", "Dog",
        "Cat", "Cat", "unknown", "'text'", "'text'", "Dog|'text'",
    ];
    let one: &'static str = format!("<?php\n{TAKES}{CALLS}").leak();
    let (takes, calls): (&'static str, &'static str) = (format!("<?php\n{TAKES}").leak(), format!("<?php\n{CALLS}").leak());
    assert_eq!(Workspace::new(&[("/w/calls.php", one)]).held("/w/calls.php"), holds);
    assert_eq!(Workspace::new(&[("/w/calls.php", calls), ("/w/takes.php", takes)]).held("/w/calls.php"), holds);
}

/// What one function leaves in a `global`, by a call it passes it to or by the
/// comment that types it, every other function reading that global finds.
#[cfg(feature = "php")]
#[test]
fn a_global_holds_what_other_functions_leave_in_it() {
    const SRC: &str = "<?php
class Dog {}
class Cat {}
function leaves(&$x) { $x = new Cat; }
/** @global Dog $pet */
function says() { global $pet; return $pet; }
/** @global Dog $pet */
function says_too() { global $pet; return $pet; }
function silent() { global $pet; return $pet; }
function passes() { global $other; leaves($other); return $other; }
function passes_too() { global $other; leaves($other); }
function reads() { global $other; return $other; }
$it = says();
$it = silent();
$it = passes();
$it = reads();
";
    assert_eq!(Workspace::new(&[("/w/shared.php", SRC)]).held("/w/shared.php"), ["Dog", "Dog|…", "Cat", "Cat|…"]);
}

/// What a call leaves in a variable where its declaration says it
/// (`@param-out`), and where it has no body to say.
#[cfg(feature = "php")]
#[test]
fn a_call_leaves_what_its_declaration_says_in_a_by_reference_parameter() {
    const SRC: &str = "<?php
class Dog {}
/** @param-out Dog $out */
function find(&$out) { $out = load(); }
/**
 * @template T
 * @param list<T> $of
 * @param-out T $first
 */
function first(array $of, &$first) { $first = pick($of); }
/** @param-out mixed $out */
function any(&$out) { }
interface Reads { public function read(&$into); }
$x = 'text'; find($x);
$it = $x;
first([new Dog], $x);
$it = $x;
function g(Reads $r) { $x = null; $r->read($x); return $x; }
$it = g(load());
$x = null; any($x);
$it = $x;
";
    assert_eq!(Workspace::new(&[("/w/a.php", SRC)]).held("/w/a.php"), ["Dog", "Dog", "unknown", "unknown"]);
}

/// `preg_match($re, $s, $m)` is where `$m` first appears: it is that
/// function's own variable, declared there.
#[cfg(feature = "php")]
#[test]
fn a_call_declares_the_variable_it_is_first_to_see() {
    let ws = Workspace::new(&[("/w/words.php", "<?php
/** @param-out list<string> $found */
function words($s, &$found) {}
function a($s) {
    words($s, $m);
    return $m;
}
function b($s) {
    words($s, $m);
    return $m;
}
function c($s) {
    words($s, $k);
    $k = 2;
    return words($_GET, $k);
}
$it = a('x');
")]);
    assert_eq!(ws.held("words.php"), ["list<string>"]);
    assert_eq!(ws.defs("words.php", "$m;\n}\nfunction b", 1), [site("words.php", 4, 15)]);
    assert_eq!(ws.defs("words.php", "$m;\n}\nfunction c", 1), [site("words.php", 8, 15)]);
    assert_eq!(ws.renames("words.php", "$m;\n}\nfunction c", 1), [site("words.php", 8, 15), site("words.php", 9, 12)]);
    assert_eq!(ws.defs("words.php", "$k);\n}", 1), [site("words.php", 13, 5)], "an assignment declares it wherever it is");
    assert_eq!(ws.defs("words.php", "$_GET", 1), []);
}

/// What a call hands a function rules out the branches whose test it cannot
/// pass, in this file and in another: only what the rest give comes back.
#[cfg(feature = "php")]
#[test]
fn a_call_reads_the_branches_its_arguments_can_take() {
    const LIB: &str = "<?php
class M { function attr() { return new Dog; } } class Dog {} class Cat {} class Eel {}
function picked($d = null) { return $d instanceof M ? $d->attr() : $d; }
function left_early($d = null) { if ($d === null) return new Cat; if (is_array($d)) { return new Dog; } return new Eel; }
function written($d) { $r = new Cat; if (is_string($d)) { $r = new Dog; } return $r; }
function chained($d) { if (is_array($d)) { return new Cat; } elseif ($d === null) { return new Dog; } else { return new Eel; } }
function matched($d) { return match (true) { is_array($d) => new Cat, $d === null => new Dog, default => new Eel }; }
function both($a, $b) { if ($a !== null && $b !== null) { return new Cat; } return new Dog; }
function nested($a, $b) { if ($a !== null) { if (is_string($b)) { return new Cat; } return new Dog; } return new Eel; }
function thrown($d) { if (!is_string($d)) { throw new Exception; } return new Cat; }
function closes($d) { if ($d === null) { return function () { return new Cat; }; } return new Dog; }
";
    let calls = "$it = picked();
$it = picked(new M);
$it = picked($any);
$it = left_early();
$it = left_early([1]);
$it = left_early('a');
$it = left_early($any);
$it = written('a');
$it = written(1);
$it = chained([1]);
$it = chained(null);
$it = chained('a');
$it = matched([1]);
$it = matched(null);
$it = matched('a');
$it = both(1, null);
$it = both(1, 'a');
$it = nested(null, 'a');
$it = nested(1, 'a');
$it = nested(1, 2);
$it = thrown('a');
$it = closes(null)();
$it = closes(1);
";
    let gives = [
        "null", // picked()
        "Dog|M", // picked(new M)
        "Dog|…", // picked($any)
        "Cat", // left_early()
        "Dog", // left_early([1])
        "Eel", // left_early('a')
        "Cat|Dog|Eel", // left_early($any)
        "Dog", // written('a')
        "Cat", // written(1)
        "Cat", // chained([1])
        "Dog", // chained(null)
        "Eel", // chained('a')
        "Cat", // matched([1])
        "Dog", // matched(null)
        "Eel", // matched('a')
        "Dog", // both(1, null)
        "Cat|Dog", // both(1, 'a')
        "Eel", // nested(null, 'a')
        "Cat", // nested(1, 'a')
        "Dog", // nested(1, 2)
        "Cat", // thrown('a')
        "Cat", // closes(null)()
        "Dog", // closes(1)
    ];
    let one = format!("{LIB}function all($any) {{\n{calls}}}\n").leak();
    assert_eq!(Workspace::new(&[("/w/one.php", one)]).held("one.php"), gives);
    let two = format!("<?php\nfunction all($any) {{\n{calls}}}\n").leak();
    assert_eq!(Workspace::new(&[("/w/lib.php", LIB), ("/w/two.php", two)]).held("two.php"), gives);
}

/// A static property, a global and a function's static local are places
/// code this call does not follow sets: a function reads each as it was or
/// anything past its entry and each call, until it writes it itself.
#[cfg(feature = "php")]
#[test]
fn php_stored_variables_open_past_entry_and_each_call() {
    let ret = |src: &str| php(src).sub_return_type_at_arity("f", Some(0));
    let bar = || crate::model::file_analysis::InferredType::ClassName(ObjectOf::exactly("Bar"));
    let unknown = Some(crate::model::file_analysis::InferredType::Unknown);
    assert_eq!(ret("<?php\nclass C { static $g = null; function f() { return self::$g; } }\n"), unknown, "a static property");
    assert_eq!(ret("<?php\n$g = null;\nfunction f() { global $g; return $g; }\n"), unknown, "a global");
    assert_eq!(ret("<?php\nfunction f() { static $n = null; $m = $n; $r = &$n; $r = 1; return $m; }\n"), unknown, "a static local another name writes keeps the last call's value");
    let written = "<?php\nclass Bar {}\n$g = null;\nfunction f() { global $g; $g = new Bar(); return $g; }\n";
    assert_eq!(ret(written), Some(bar()), "a write the body follows replaces what came before");
    let called = "<?php\nclass Bar {}\n$g = null;\nfunction f() { global $g; $g = new Bar(); hi(); return $g; }\n";
    assert_eq!(ret(called), Some(crate::model::file_analysis::InferredType::Open(Box::new(bar()), Beside::Anything)), "a call may set it");
}

/// A subscript whose key is a variable reads what any of the keys holds.
#[cfg(feature = "php")]
#[test]
fn a_subscript_by_a_variable_gives_what_its_keys_hold() {
    let fa = php("<?php\nclass R {}\nclass W {}\nfunction f($k) { $o = ['r' => new R, 'w' => new W]; return $o[$k]; }\n");
    let given = fa.sub_return_type_at_arity("f", None).map(|t| fa.render_type(&t));
    assert_eq!(given.as_deref(), Some("Hopefully<R|W>"));
}

/// `new $c` makes an object of whichever class `$c` names.
#[cfg(feature = "php")]
#[test]
fn new_on_a_value_of_several_classes_makes_one_of_each() {
    let fa = php("<?php\nclass R {}\nclass W {}\nclass K {\n  const MAP = ['r' => R::class, 'w' => W::class];\n  function f($k) { $c = self::MAP[$k]; return new $c(); }\n  function g($k) { if ($k) { $c = R::class; } else { $c = nope(); } return new $c(); }\n}\n");
    let given = |name| fa.sub_return_type_at_arity(name, None).map(|t| fa.render_type(&t));
    assert_eq!(given("f").as_deref(), Some("R|W"));
    assert_eq!(given("g").as_deref(), Some("R|…"));
}

/// A list that becomes a map inside a loop settles, whichever way it does:
/// by a key written, by a key taken out, or on one path of a branch.
#[cfg(feature = "php")]
#[test]
fn a_list_a_loop_turns_into_a_map_settles() {
    let ret = |body: &str| {
        let fa = php(&format!("<?php\nfunction f($k) {{\n    $h = [];\n    while (1) {{ {body} }}\n    return $h;\n}}\n"));
        fa.sub_return_type_at_arity("f", None).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    // One rest holds the values under numbers and under other keys, so `a`,
    // missing where the loop never ran, may hold any of them.
    assert_eq!(ret("$h[$k] = 1; $h['a'] = 1;"), "array{a?: int|float, …}", "a computed key, then a named one");
    assert_eq!(ret("unset($h['a']);"), "array", "a key taken out");
    assert_eq!(ret("$h[$k] = 1; if ($k) { $h['a'] = 1; }"), "array{a?: int|float, …}", "a named key on one path");
}

/// What the file holds beside a sub changes nothing it returns: two lists and
/// a map join to one type whichever the solver met first.
#[cfg(feature = "php")]
#[test]
fn a_list_and_a_map_join_the_same_beside_another_function() {
    let f = "
    public function f(int $x, array $ys) {
        if ($x == 1) { return [1]; }
        if ($x == 2) { $r = []; foreach ($ys as $y) { $r[] = 's'; } return $r; }
        return ['k' => 1];
    }
    public function at($x, array $ys) { $v = $this->f($x, $ys); return $v[0]; }
}
";
    let e = "    public function e(int $x) { if ($x) { return ['k' => 1]; } return 5; }";
    let returns = |src: String, name: &str| {
        let fa = php(&src);
        fa.sub_return_type_at_arity(name, None).map(|t| fa.render_type(&t)).unwrap_or_default()
    };
    for (name, says) in [("f", "array{k?: int|float, …}"), ("at", "Hopefully<int|float|'s'>")] {
        assert_eq!(returns(format!("<?php\nclass A {{{f}"), name), says, "{name}");
        assert_eq!(returns(format!("<?php\nclass A {{\n{e}{f}"), name), says, "{name}, beside `e`");
    }
}

/// A list is a map keyed by position (`Subsumption::ListIntoMap`): a key
/// write names a position or makes the map, and a list write on a map
/// lands on some key, as the solver's write lays it.
#[cfg(feature = "php")]
#[test]
fn a_key_write_on_a_list_lands_where_a_list_is_a_map() {
    let src = "<?php
function f($c, $i) {
    $x = [1, 2, 3];
    $x[0] = 's';
    $w = [1, 2, 3];
    $w['k'] = 's';
    $n = [[1], [2]];
    $n[0]['k'] = 's';
    $h = ['a' => 1];
    $h[] = 's';
    $m = ['a' => 1];
    array_pop($m);
    $z = 0;
}
";
    let fa = php(src);
    let shown = |v: &str| fa.inferred_type_via_bag(v, tree_sitter::Point { row: 12, column: 4 }).map(|t| fa.render_type(&t)).unwrap_or_default();
    let got: Vec<String> = ["x", "w", "n", "h", "m"].iter().map(|v| shown(v)).collect();
    assert_eq!(
        got,
        [
            "array{'s', int|float, int|float}",
            "array{0: int|float, 1: int|float, 2: int|float, k: 's'}",
            "array{array{0: int|float, k: 's'}, array{int|float}}",
            "array{a: int|float|'s', …}",
            "array{a: int|float, …}",
        ]
    );
}
/// What a loop over nothing binds has no type: PHP's own functions fill an
/// array they take by reference, which no fact here says, so an empty value
/// is no proof that the loop never runs. What does fill it still binds.
#[cfg(feature = "php")]
#[test]
fn a_loop_over_nothing_in_sight_gives_no_answer() {
    for (before, looped, want) in [
        ("$c = []; preg_match_all('/./', $q, $c);", "$c[0]", None),
        ("$c = []; preg_match_all('/./', $q, $c);", "$c", None),
        ("$c = null; preg_match('/./', $q, $c);", "$c", None),
        ("$c = ['a' => 1];", "$c['b']", None),
        ("if ($q) { $c = null; } else { $c = [1]; }", "$c", Some(InferredType::Numeric)),
    ] {
        let src = format!("<?php\nfunction f($q) {{ {before} foreach ({looped} as $x) {{ $y = $x; return 1; }} }}\n");
        let at = crate::model::witnesses::ReadPoint::position(tree_sitter::Point::new(1, src.lines().nth(1).unwrap().find("return").unwrap()));
        let fa = php(&src);
        assert_eq!(fa.inferred_type_via_bag_ctx("x", at, None), want, "{src}");
        assert_eq!(fa.inferred_type_via_bag_ctx("y", at, None), want, "{src}");
    }
}

/// A parameter holds what the call that entered its function passes it: by
/// place, by name, unpacked from an array, or gathered by `...$rest`. Its
/// default stands where the call passes it nothing.
#[cfg(feature = "php")]
#[test]
fn a_parameter_holds_what_the_call_passes() {
    use crate::model::file_analysis::format_inferred_type;
    let src = "<?php
class A { function go() {} }
class B {}
class T {
    public function id($x) { return $x; }
    public static function sid($x) { return $x; }
    public static function via($x) { return self::sid($x); }
}
function same($x) { return $x; }
function second($a, $b = new A()) { return $b; }
function alone($x = new B(), $n = 'n') { return $x; }
function word($x, $n = 'n') { return $n; }
function first(...$xs) { return $xs[0]; }
function tail($a, ...$xs) { return $xs; }
function hand(...$xs) { return second(...$xs); }
function reset_it($x) { $x = new B(); return $x; }
$t = new T();
$place = same(new A());
$method = $t->id(new A());
$static = T::sid(new A());
$twice = T::via(new A());
$other = same(new B());
$default = second(1);
$nothing = alone();
$by_name_alone = alone(n: 1);
$literal = word(1);
$passed = second(1, new B());
$named = second(b: new B(), a: 1);
$left_out = second(a: 1);
$rest = first(new A(), 1);
$rest_tail = tail(1, new A(), new B());
$handed = hand(1, new B());
$list = [1, new B()];
$from_list = second(...$list);
$keyed = ['b' => new B(), 'a' => 1];
$from_keys = second(...$keyed);
$written = reset_it(new A());
end();
";
    let fa = php(src);
    let end = at(src, "end();", 0);
    for (var, holds) in [
        ("place", "A"),
        ("method", "A"),
        ("static", "A"),
        ("twice", "A"),
        ("other", "B"),
        ("default", "A"),
        ("nothing", "B"),
        ("by_name_alone", "B"),
        ("literal", "'n'"),
        ("passed", "B"),
        ("named", "B"),
        ("left_out", "A"),
        ("rest", "A"),
        ("rest_tail", "Sequence<A, B>"),
        ("handed", "B"),
        ("from_list", "B"),
        ("from_keys", "B"),
        ("written", "B"),
    ] {
        let t = fa.inferred_type_via_bag(var, end);
        assert_eq!(t.as_ref().map(format_inferred_type).as_deref(), Some(holds), "${var}");
    }
}

/// An array that goes on for an unknown length fills the places it starts
/// with.
#[cfg(feature = "php")]
#[test]
fn an_unpacked_array_fills_the_places_it_starts_with() {
    const SRC: &str = "<?php
class A {}
class B {}
function first($a, $b = 1) { return $a; }
function second($a, $b = 1) { return $b; }
$l = [new A, new B, ...load()];
$it = first(...$l);
$it = second(...$l);
$it = second(...[new A, ...load()]);
";
    assert_eq!(Workspace::new(&[("/w/A.php", SRC)]).held("/w/A.php"), ["A", "B", "unknown"]);
}

/// An array nobody has measured may fill any place and any name, so a
/// parameter it may reach holds neither its default nor a guess.
#[cfg(feature = "php")]
#[test]
fn an_unmeasured_array_leaves_the_parameters_it_may_fill_untold() {
    let src = "<?php
class A {}
function second($a, $b = new A()) { return $b; }
$r = second(1, ...load());
end();
";
    assert_eq!(php(src).inferred_type_via_bag("r", at(src, "end();", 0)).filter(|t| t.class_name().is_some()), None);
}

/// The call and the function it reaches may be in two files.
#[cfg(feature = "php")]
#[test]
fn a_parameter_holds_what_a_call_in_another_file_passes() {
    let lib = "<?php
function second($a, $b = null) { return $b; }
";
    let user = "<?php
class A { function go() {} }
class B { function go() {} }
second(1, new A())->go();
second(b: new B(), a: 1)->go();
";
    let ws = Workspace::new(&[("/fake/lib.php", lib), ("/fake/user.php", user)]);
    assert_eq!(ws.defs("user.php", "new A())->go", 11), [site("user.php", 1, 19)]);
    assert_eq!(ws.defs("user.php", "a: 1)->go", 8), [site("user.php", 2, 19)]);
}

/// A write in one arm ends what the test said of the variable there and
/// nowhere else: the next arm runs only when the first did not.
#[cfg(feature = "php")]
#[test]
fn a_rebind_in_one_arm_leaves_the_later_arms_their_fact() {
    let fa = php("<?php\nfunction f($x, $c) {\n    if ($x !== null) {\n        $x = 1;\n    } elseif ($c) {\n        $x = 'a';\n        g($x);\n    } else {\n        g($x);\n    }\n}\n");
    let at = |row: usize| fa.inferred_type_via_bag("x", tree_sitter::Point::new(row, 10));
    assert_eq!(at(6), Some(crate::model::file_analysis::InferredType::text("a")), "rebound in this arm");
    assert_eq!(at(8), Some(crate::model::file_analysis::InferredType::Undef), "neither write ran");
}

/// What `function t()` with this body returns, as shown.
#[cfg(feature = "php")]
fn returned(body: &str) -> Option<String> {
    let fa = php(&format!("<?php\nclass B {{}}\nclass C {{}}\nfunction t($n) {{ {body} }}\n"));
    fa.sub_return_type_at_arity("t", None).map(|t| fa.render_type(&t))
}

/// A choice is one of its arms: `?:` and `??` give the left where it holds a
/// value, and an arm that throws gives none.
#[cfg(feature = "php")]
#[test]
fn a_php_choice_gives_one_of_its_arms() {
    for (value, shown) in [
        ("$n ? new B : new C", "B|C"),
        ("$n ? new B : null", "B|null"),
        ("$n ? new B : throw new C", "B"),
        ("(rand() ? new B : null) ?: new C", "B|C"),
        ("(rand() ? new B : null) ?? new C", "B|C"),
        ("(rand() ? new B : null) ?? throw new C", "B"),
        ("match ($n) { 1, 2 => new B, 3 => new C }", "B|C"),
        ("match ($n) { 1 => new B, default => throw new C }", "B"),
        ("match ($n) { default => new B }", "B"),
    ] {
        assert_eq!(returned(&format!("return {value};")).as_deref(), Some(shown), "{value}");
    }
}

/// `[…] =` and `list(…) =` hand each name the slot its place or its key
/// names, however deep, in an assignment and in a loop.
#[cfg(feature = "php")]
#[test]
fn a_php_array_is_taken_apart_into_names() {
    for (body, shown) in [
        ("[$x, $y] = [new B, new C]; return $y;", "C"),
        ("[, $y] = [new B, new C]; return $y;", "C"),
        ("[$x, [$y, $z]] = [1, [new B, new C]]; return $z;", "C"),
        ("list($x, list($y)) = [1, [new B]]; return $y;", "B"),
        ("['b' => $x, 'c' => $y] = ['c' => new C, 'b' => new B]; return $y;", "C"),
        ("['b' => ['c' => $x]] = ['b' => ['c' => new C]]; return $x;", "C"),
        ("[3 => $x] = [3 => new B]; return $x;", "B"),
        ("$k = 'c'; [$k => $x] = ['c' => new C]; return $x;", "C"),
        ("$k = new C; [$k->id => $x] = [1]; [$k => $x] = [1]; return $k;", "C"),
        ("foreach ([[1, new B]] as [$x, $y]) { return $y; }", "B"),
        ("foreach ([['c' => new C]] as $i => ['c' => $x]) { return $x; }", "C"),
    ] {
        assert_eq!(returned(body).as_deref(), Some(shown), "{body}");
    }
}

/// A property, a static one and an element each take their slot too, and a
/// key among them is read, not written.
#[cfg(feature = "php")]
#[test]
fn a_php_array_is_taken_apart_into_places() {
    let class = "class A {}\nclass B {}\n";
    for (body, shown) in [
        ("$z = []; [$z['a'], $z['b']['c']] = [new A, new B]; return $z['b']['c'];", "B"),
        ("$o = new P; [$o->x, [$o->y, P::$s]] = [new A, [new B, new A]]; return $o->y;", "B|…"),
        ("$o = new P; [$o->x, [$o->y, P::$s]] = [new A, [new B, new A]]; return P::$s;", "A|…"),
        ("$o = new P; $o->x = new A; [$o->x => $v] = f(); return $o->x;", "A|…"),
    ] {
        let src = format!("<?php\n{class}class P {{ public $x; public $y; public static $s; }}\nfunction t() {{ {body} }}\n");
        let fa = php(&src);
        assert_eq!(fa.sub_return_type_at_arity("t", None).map(|t| fa.render_type(&t)).as_deref(), Some(shown), "{body}");
    }
}

/// The right side is read before any name is written.
#[cfg(feature = "php")]
#[test]
fn a_php_swap_swaps() {
    assert_eq!(returned("$x = new B; $y = new C; [$x, $y] = [$y, $x]; return $x;").as_deref(), Some("C"));
    assert_eq!(returned("$x = new B; $y = new C; [$x, $y] = [$y, $x]; return $y;").as_deref(), Some("B"));
}

/// Most operators and casts say by their name what they give.
#[cfg(feature = "php")]
#[test]
fn a_php_operator_states_its_value() {
    for (value, shown) in [
        ("'a' . $n", "string"),
        ("($n . 'a')", "string"),
        ("(string) $n", "string"),
        ("$n * 2", "int|float"),
        ("-$n", "int|float"),
        ("(int) $n", "int|float"),
        ("$n == 2", "bool"),
        ("$n && $n", "bool"),
        ("$n instanceof B", "bool"),
        ("!$n", "bool"),
        ("(bool) $n", "bool"),
    ] {
        assert_eq!(returned(&format!("$x = {value}; return $x;")).as_deref(), Some(shown), "{value}");
    }
}

/// A compound write leaves the variable holding what it gives: `??=` what
/// was there, or the right side where that was nothing.
#[cfg(feature = "php")]
#[test]
fn a_php_compound_write_stores_its_value() {
    for (body, shown) in [
        ("$x = new B; $x .= 'b'; return $x;", "string"),
        ("$x = 'b'; $x -= 1; return $x;", "int|float"),
        ("$x = null; $x++; return $x;", "int|float"),
        ("$x = null; $x ??= new B; return $x;", "B"),
        ("$x = new B; $x ??= new C; return $x;", "B|C"),
        ("$x = 1; return $x .= 'b';", "string"),
        ("$x = ['a' => 1]; $x['a'] .= 'b'; return $x['a'];", "string"),
        ("$x = ['a' => null]; $x['a'] ??= new B; return $x['a'];", "B"),
        ("$x = []; $x['a'] ??= new B; return $x['a'];", "B"),
        ("$x = 1; $x += 2; return $x;", "int|float"),
    ] {
        assert_eq!(returned(body).as_deref(), Some(shown), "{body}");
    }
}

/// A choice on the right side of an element's write is the value written,
/// not code around the write, so the element holds nothing it held before.
#[cfg(feature = "php")]
#[test]
fn a_php_element_written_with_a_choice_is_replaced() {
    assert_eq!(returned("$x = ['a' => 1]; $x['a'] = $n ? new B : new C; return $x['a'];").as_deref(), Some("B|C"));
}

#[cfg(feature = "php")]
#[test]
fn a_php_copy_or_a_silenced_value_is_its_operand() {
    assert_eq!(returned("$b = new B; return clone $b;").as_deref(), Some("B"));
    assert_eq!(returned("$b = new B; return @$b;").as_deref(), Some("B"));
}

/// The right of `??` runs only where the left is null, so what it writes is
/// one of two ways here.
#[cfg(feature = "php")]
#[test]
fn a_write_right_of_a_null_test_may_not_have_run() {
    assert_eq!(returned("$x = null; $n ?? ($x = new B); return $x;").as_deref(), Some("B|null"));
    assert_eq!(returned("$x = null; $n ??= ($x = new B); return $x;").as_deref(), Some("B|null"));
}

#[cfg(feature = "php")]
#[test]
fn a_php_goto_back_carries_what_was_written_past_the_label() {
    assert_eq!(returned("$h = null; $x = null; AG: $x = $h; $h = new B; if ($n) goto AG; return $x;").as_deref(), Some("B|null"));
}

#[cfg(feature = "php")]
#[test]
fn a_continue_carries_what_the_finally_it_runs_wrote() {
    let body = "$h = null; $x = null; foreach ([1, 2] as $i) { try { $x = $h; continue; } finally { $h = new B; } } return $x;";
    assert_eq!(returned(body).as_deref(), Some("B|null"));
}

#[cfg(feature = "php")]
#[test]
fn a_break_carries_what_the_outermost_finally_it_runs_wrote() {
    let body = "$h = null; foreach ([1, 2] as $i) { try { try { break; } finally { $h = new C; } } finally { $h = new B; } } return $h;";
    assert_eq!(returned(body).as_deref(), Some("B|null"));
}

/// The `finally` writes nothing, so the loop is left with what the body wrote.
#[cfg(feature = "php")]
#[test]
fn a_break_carries_its_own_write_through_a_finally() {
    let body = "$h = null; foreach ([1, 2] as $i) { try { $h = new B; break; } finally { $z = 1; } } return $h;";
    assert_eq!(returned(body).as_deref(), Some("B|null"));
}

/// Open, as code a reference to it is handed to may write it too.
#[cfg(feature = "php")]
#[test]
fn a_php_static_local_holds_a_key_the_last_call_wrote() {
    let body = "static $s = ['z' => null]; $x = $s['z']; $s['z'] = new B; return $x;";
    assert_eq!(returned(body).as_deref(), Some("B|…"));
}

#[cfg(feature = "php")]
#[test]
fn a_php_static_local_held_by_reference_in_an_array_reads_open() {
    let body = "static $s = null; $x = $s; $a = [&$s]; $a[0] = 1; return $x;";
    assert_eq!(returned(body).as_deref(), Some("unknown"));
}

#[cfg(feature = "php")]
#[test]
fn a_finally_reads_what_was_written_before_a_return() {
    let body = "$h = null; try { if ($n) { $h = new B; return 1; } } finally { return $h; }";
    assert_eq!(returned(body).as_deref(), Some("int|float|B|null"));
}

#[cfg(feature = "php")]
#[test]
fn code_past_a_finally_reads_nothing_a_return_carried_off() {
    let body = "$h = null; try { if ($n) { $h = new B; return 1; } } finally { $z = 1; } return $h;";
    assert_eq!(returned(body).as_deref(), Some("int|float|null"));
}

/// The closure returns from itself, so what it may read is no path into the
/// `finally`.
#[cfg(feature = "php")]
#[test]
fn a_return_in_a_closure_runs_no_finally_around_it() {
    let body = "$h = null; $x = 1; try { $h = 5; $f = function () use (&$h) { return $h; }; $h = 6; } finally { $x = $h; } $h = new B; return $x;";
    assert_eq!(returned(body).as_deref(), Some("int|float|null"));
}

/// `global $g` in the first function that names it declares the file's `$g`,
/// not a local of that function: another caller may have set it.
#[cfg(feature = "php")]
#[test]
fn a_global_the_function_itself_first_names_reads_open_on_entry() {
    let body = "global $g; $x = $g; $g = new B; return $x;";
    assert_eq!(returned(body).as_deref(), Some("unknown"));
}

/// The callee may take the variable by reference and write it.
#[cfg(feature = "php")]
#[test]
fn a_php_static_local_handed_to_a_call_reads_open() {
    assert_eq!(returned("static $s = null; $x = $s; g($s); return $x;").as_deref(), Some("unknown"));
}

/// A numbered key of a list is a place in it, whatever stands beside it, till
/// a key that is no next place makes a map of the list.
#[cfg(feature = "php")]
#[test]
fn a_numbered_key_reads_its_place_in_a_long_list() {
    let row = ["1"; 12].join(", ");
    let fa = php(&format!(
        "<?php\nclass A {{}}\nfunction placed() {{ $k = [{row}]; $k[3] = new A(); $k[] = 'x'; return [$k[2], $k[3], $k['4'], $k[12]]; }}\nfunction mapped() {{ $k = [{row}]; $k[3] = new A(); $k['z'] = 'x'; return [$k[2], $k[3], $k['4'], $k['z']]; }}\n"
    ));
    let returned = |f: &str| fa.render_type(&fa.sub_return_type_at_arity(f, None).unwrap_or_else(|| panic!("{f} answers")));
    assert_eq!(returned("placed"), "array{int|float, A, int|float, 'x'}");
    assert_eq!(returned("mapped"), "array{int|float, A, int|float, 'x'}");
}

/// `new Lib` is an object of exactly `Lib`, so a call on it asks `Lib`
/// alone, its own calls on `$this` included; what a test or a declared type
/// lets in may be a child, whose methods answer too
/// (`docs/adr/exact-classes.md`).
#[cfg(feature = "php")]
#[test]
fn a_call_asks_the_children_only_where_the_object_may_be_one() {
    for (body, reads) in [
        ("$r = (new Lib())->mk();", "'x'"),
        ("$o = new Lib(); $r = $o->mk();", "'x'"),
        ("$o = new Lib(); $r = $o->go();", "'x'"),
        ("$o = new Kid(); $r = $o->go();", "bool"),
        ("if ($c) { $o = new Kid(); } else { $o = new Lib(); } $r = $o->mk();", "bool|'x'"),
        ("$r = $y->mk();", "bool|'x'"),
        ("$r = $y->go();", "bool|'x'"),
        ("if (!($c instanceof Lib)) { return; } $r = $c->mk();", "bool|'x'"),
    ] {
        let src = format!(
            "<?php\nclass Lib {{ function mk() {{ return 'x'; }} function go() {{ return $this->mk(); }} }}\n\
             class Kid extends Lib {{ function mk() {{ return true; }} }}\n\
             function f(Lib $y, $c) {{ {body} return $r; }}\n"
        );
        let fa = php(&src);
        let held = fa.sub_return_type_at_arity("f", None).map(|t| fa.render_type(&t));
        assert_eq!(held.as_deref(), Some(reads), "{body}");
    }
}

/// PHP looks a method up in the class, then its traits (each with its own
/// traits), then its parent, wherever the `use` is written; an interface's
/// declaration is reached last. `parent::` names the parent class alone.
#[cfg(feature = "php")]
#[test]
fn a_php_traits_method_stands_before_an_inherited_one() {
    let fa = php(
        "<?php
class B {}
class C {}
interface I { function m(); function only(); }
class P { function m() { return new C; } }
trait T { function m() { return new B; } }
trait V { use T; }
abstract class K extends P implements I { use T; function up() { return parent::m(); } }
abstract class L extends P implements I { use V; }
class M extends P { use T; function m() { return new C; } }
enum E implements I { use T; }
",
    );
    for (class, method, on, shown) in [
        ("K", "m", "T", Some("B")),
        ("L", "m", "T", Some("B")),
        ("M", "m", "M", Some("C")),
        ("E", "m", "T", Some("B")),
        ("K", "only", "I", None),
        ("K", "up", "K", Some("C")),
    ] {
        let found = fa.resolve_method_in_ancestors(class, method, None).map(|r| r.class().to_string());
        assert_eq!(found.as_deref(), Some(on), "{class}::{method}");
        let given = fa.find_method_return_type(class, method, None, None).map(|t| fa.render_type(&t));
        assert_eq!(given.as_deref(), shown, "{class}::{method}");
    }
}

/// `use T { m as go; }` gives T's `m` another name: `go` is found, typed and
/// given its named arguments as `m` is, in whichever file T is, while the
/// class's own `m` stays its own. Each name renames its own uses.
#[cfg(feature = "php")]
#[test]
fn a_trait_method_answers_to_its_alias() {
    const USE: &str = "<?php
class P { function k() { return new C; } }
class K extends P {
  use U, T { k as go; T::sized as protected em; u as private; }
  function k() { return $this->go(); }
}
$k = new K;
$made = $k->go();
$made->b();
$same = $k->em(size: 1);
$same->k();
";
    const TRAITS: &str = "<?php
class B { function b() {} }
class C { function c() {} }
trait T {
  function sized(int $size): static { return $this; }
  function k() { return new B; }
}
trait U { function u() { return new C; } }
";
    let ws = Workspace::new(&[("/w/traits.php", TRAITS), ("/w/use.php", USE)]);
    let k_of_t = [site("traits.php", 5, 11)];
    assert_eq!(ws.defs("use.php", "$k->go", 4), k_of_t);
    assert_eq!(ws.defs("use.php", "k as go", 0), k_of_t);
    assert_eq!(ws.defs("use.php", "$made->b", 7), [site("traits.php", 1, 19)]);
    assert_eq!(ws.defs("use.php", "$k->em", 4), [site("traits.php", 4, 11)]);
    assert_eq!(ws.defs("use.php", "T::sized", 3), [site("traits.php", 4, 11)]);
    assert_eq!(ws.defs("use.php", "size: 1", 0), [site("traits.php", 4, 22)]);
    assert_eq!(ws.defs("use.php", "$same->k", 7), [site("use.php", 4, 11)]);
    // the alias and its uses; a trait's method, where the clause names it
    let go = [site("use.php", 3, 18), site("use.php", 4, 31), site("use.php", 7, 12)];
    assert_eq!(ws.renames("use.php", "$k->go", 4), go);
    assert_eq!(ws.renames("use.php", "go; T::", 0), go);
    assert_eq!(ws.renames("traits.php", "sized(", 0), [site("traits.php", 4, 11), site("use.php", 3, 25)]);
    assert_eq!(ws.renames("traits.php", "u()", 0), [site("traits.php", 7, 19), site("use.php", 3, 48)]);
}

/// What a docblock's type parameter is, a call's arguments say: a class
/// name's class, a list's element, one of several, the default of one left
/// out. One that says nothing, or steps outside the bound, leaves the bound.
#[cfg(feature = "php")]
#[test]
fn a_call_picks_a_docblocks_type_parameter() {
    const LIB: &str = r#"<?php
namespace Lib;
class Dog implements Pet {}
class Cat implements Pet {}
class Mock {}
interface Pet {}
class Of {
/**
 * @template T of object
 * @param class-string<T> $id
 * @return T
 */
public static function make(int $n, string $id = Cat::class) { return x($id); }
/** @template T
 * @param T[] $of
 * @return T|null */
public static function first(array $of) { return x($of); }
/** @template K
 * @template V
 * @param iterable<K, V> $of
 * @return array<K, list<V>> */
public static function group($of) { return x($of); }
/** @template T
 * @param T ...$of
 * @return T */
public static function any(...$of) { return x($of); }
/** @template T of object
 * @param class-string<T>|T $id
 * @return Mock&T */
public static function mock($id) { return x($id); }
/** @template T of Pet
 * @param T|null $pet
 * @return T */
public static function pet($pet) { return x($pet); }
}
"#;
    const APP: &str = r#"<?php
namespace App;
use Lib\{Dog, Cat, Mock, Of};
$it = Of::make(1, Dog::class);
$it = Of::make(id: Dog::class, n: 1);
$it = Of::make(1);
$it = Of::make(1, $any);
$it = Of::first([new Dog, new Cat]);
$it = Of::group([new Dog])[0][0];
$it = Of::any(new Dog, new Cat);
$it = Of::mock(Dog::class);
$it = Of::mock(new Dog);
$it = Of::mock($any);
$it = Of::pet(new Dog);
$it = Of::pet(new Mock);
"#;
    let says = [
        "Lib\\Dog",
        "Lib\\Dog",
        "Lib\\Cat",
        "unknown",
        "Lib\\Cat|Lib\\Dog|null",
        "Hopefully<Lib\\Dog>",
        "Lib\\Cat|Lib\\Dog",
        "Lib\\Dog&Lib\\Mock",
        "Lib\\Dog&Lib\\Mock",
        "Lib\\Mock",
        "Lib\\Dog",
        "Lib\\Pet",
    ];
    assert_eq!(Workspace::new(&[("/w/Lib.php", LIB), ("/w/App.php", APP)]).held("App.php"), says);
}

/// `($x is T ? A : B)` gives the branch the call's argument takes, and
/// either where that does not show: a test may ask more than the type we
/// read it as.
#[cfg(feature = "php")]
#[test]
fn a_call_picks_a_docblocks_branch() {
    const LIB: &str = r#"<?php
namespace Lib;
class Dog {}
class Cat {}
class Box {
    /** @template T
     * @param string|class-string<T>|null $id
     * @return ($id is class-string<T> ? T : ($id is null ? Box : mixed)) */
    public function get($id = null) { return x($id); }
    /** @return ($n is not string ? Dog : Cat) */
    public static function either($n) { return x($n); }
    /** @return ($n is non-empty-string ? Dog : Cat) */
    public static function some($n) { return x($n); }
    /** @return ($n is callable ? Dog : Cat) */
    public static function call($n) { return x($n); }
    /** @return (func_num_args() is 1 ? Dog : Cat) */
    public function count($a, $b = 1) { return x($a); }
}
"#;
    const APP: &str = r#"<?php
namespace App;
use Lib\{Dog, Cat, Box};
$it = (new Box)->get(Dog::class);
$it = (new Box)->get();
$it = (new Box)->get('router');
$it = Box::either('a');
$it = Box::either(1);
$it = Box::either($any);
$it = Box::some(null);
$it = Box::some('a');
$it = Box::call('strlen');
$it = (new Box)->count(1);
$it = (new Box)->count(1, 2);
$it = (new Box)->count(...$any);
"#;
    let says = [
        "Lib\\Dog",
        "Lib\\Box",
        "unknown",
        "Lib\\Cat",
        "Lib\\Dog",
        "Lib\\Cat|Lib\\Dog",
        "Lib\\Cat",
        "Lib\\Cat|Lib\\Dog",
        "Lib\\Cat|Lib\\Dog",
        "Lib\\Dog",
        "Lib\\Cat",
        "Lib\\Cat|Lib\\Dog",
    ];
    assert_eq!(Workspace::new(&[("/w/Lib.php", LIB), ("/w/App.php", APP)]).held("App.php"), says);
}

/// Past an `assert`, what it tests holds, by the same rules as past an `if`
/// that leaves where it fails.
#[cfg(feature = "php")]
#[test]
fn an_assert_proves_what_it_tests() {
    let read = |body: &str| {
        let src = format!("<?php\nnamespace N;\nclass Foo {{}}\nclass Bar {{}}\nfunction f($x, ?Foo $y) {{\n    {body}\n}}\n");
        let fa = php(&src);
        ["x", "y"].map(|var| fa.inferred_type_via_bag(var, at(&src, "run();", 0)).map_or_else(|| "unknown".to_string(), |t| fa.render_type(&t)))
    };
    assert_eq!(read("assert($x instanceof Foo); $x->run();"), ["N\\Foo", "N\\Foo|null"]);
    assert_eq!(read("\\assert($x instanceof Foo && $y !== null, 'why'); $x->run();"), ["N\\Foo", "N\\Foo"]);
    assert_eq!(read("assert(!$x instanceof Foo); $x->run();"), ["unknown", "N\\Foo|null"]);
    assert_eq!(read("if ($x) { assert($x instanceof Foo); } $x->run();")[0], "unknown");
    assert_eq!(read("assert($x instanceof Foo); $x = new Bar(); $x->run();")[0], "N\\Bar");
}

/// Tests of one subject that each prove a type prove, where any one of them
/// holds, that it is one of those types; a side that says nothing of it
/// leaves it as it was.
#[cfg(feature = "php")]
#[test]
fn one_of_several_tests_proves_one_of_their_types() {
    let read = |body: &str| {
        let src = format!("<?php\nnamespace N;\nclass A {{}}\nclass B {{}}\nclass C {{}}\nfunction f($x, $y) {{\n    {body}\n}}\n");
        let fa = php(&src);
        fa.inferred_type_via_bag("x", at(&src, "$x->run", 0)).map_or_else(|| "unknown".to_string(), |t| fa.render_type(&t))
    };
    assert_eq!(read("if ($x instanceof A || $x instanceof B) { $x->run(); }"), "N\\A|N\\B");
    assert_eq!(read("if ($x instanceof A || ($x instanceof B || $x instanceof C) && $y) { $x->run(); }"), "N\\A|N\\B|N\\C");
    assert_eq!(read("if (!$x instanceof A && !$x instanceof B) { return; } $x->run();"), "N\\A|N\\B");
    assert_eq!(read("if ($x === null || $x instanceof A) { $x->run(); }"), "N\\A|null");
    assert_eq!(read("if ($x instanceof A || $y) { $x->run(); }"), "unknown");
    assert_eq!(read("if ($x instanceof A || $y instanceof B) { $x->run(); }"), "unknown");
    assert_eq!(read("if ($x instanceof A || $x instanceof B) { } $x->run();"), "unknown");
    assert_eq!(read("if ($x instanceof A || $x instanceof B) { $x = new C; $x->run(); }"), "N\\C");
}

/// The other ways PHP asks an object's class prove what `instanceof` does,
/// and `match (true)` runs an arm where its condition holds.
#[cfg(feature = "php")]
#[test]
fn a_class_test_is_read_however_it_is_written() {
    let read = |body: &str| {
        let src = format!("<?php\nnamespace N;\nclass A {{}}\nclass B {{}}\nclass C {{}}\nfunction f($x, $y) {{\n    {body}\n}}\n");
        let fa = php(&src);
        fa.inferred_type_via_bag("x", at(&src, "$x->run", 0)).map_or_else(|| "unknown".to_string(), |t| fa.render_type(&t))
    };
    for test in ["is_a($x, A::class)", "$x::class === A::class", "A::class == $x::class", "get_class($x) === A::class", "A::class === \\get_class($x)"] {
        assert_eq!(read(&format!("if ({test}) {{ $x->run(); }}")), "N\\A", "{test}");
    }
    assert_eq!(read("if ($x::class === $y::class) { $x->run(); }"), "unknown");
    assert_eq!(read("return match (true) { $x instanceof A => $x->run(), default => 1 };"), "N\\A");
    assert_eq!(read("return match (true) { $y => 1, $x instanceof A, $x instanceof B => $x->run(), default => 1 };"), "N\\A|N\\B");
    assert_eq!(read("return match (true) { !$x instanceof A => 1, default => $x->run() };"), "N\\A");
    assert_eq!(read("return match ($y) { $x instanceof A => $x->run(), default => 1 };"), "unknown");
    // What an arm stores is nothing the arms after it see.
    assert_eq!(read("$x = new A; match (true) { $y > 3 => 1, $y > 2 => $x = new B, $y > 1 => $x->run() };"), "N\\A");
    assert_eq!(read("$x = new A; match (true) { $y > 3 => 1, $y > 2 => $x = new B, $y > 1 => 1, default => $x->run() };"), "N\\A");
    assert_eq!(read("$x = new A; match (true) { $y > 3 => 1, $y > 2 => 1, $y > 1 => $x = new B, default => 1 }; $x->run();"), "N\\A|N\\B");
}

/// A `match` runs one of its arms, or throws where none fits: what an arm
/// stores no other arm sees, and all of them may have run past it.
#[cfg(feature = "php")]
#[test]
fn a_match_runs_one_arm_or_throws() {
    for (body, says) in [
        ("match ($y) { 1 => $x = new A, 2, 3 => $x = new B }; $x->run();", "N\\A|N\\B"),
        ("$x = new C; match ($y) { 1 => $x = new A, 2 => $x = new B }; $x->run();", "N\\A|N\\B"),
        ("$x = new C; match ($y) { 1 => $x = new A, default => 1 }; $x->run();", "N\\A|N\\C"),
        ("$x = new C; match ($y) { default => 1, 1 => $x = new A, 2 => $x = new B }; $x->run();", "N\\A|N\\B|N\\C"),
        ("$x = new C; match ($y) { 0 => 1, default => $x = new A, 2 => $x = new B }; $x->run();", "N\\A|N\\B|N\\C"),
        ("$x = new C; match ($y) { 1 => $x = new A }; $x->run();", "N\\A"),
        ("$x = new C; match ($y) { default => $x = new A }; $x->run();", "N\\A"),
        ("$x = new C; match ($y) { 1 => $x = new A, 2 => $x->run() };", "N\\C"),
        ("$x = new C; match (true) { $y > 1 => $x = new A, $y > 0 => $x = new B }; $x->run();", "N\\A|N\\B"),
        ("$x = new C; match (true) { default => $x = new A, $y > 0 => $x = new B }; $x->run();", "N\\A|N\\B"),
        ("$x = new C; match ($y) { 1 => $x = new A, 2 => throw new C }; $x->run();", "N\\A"),
        ("$x = new C; $z = match ($y) { 1 => $x = new A, default => throw new C }; $x->run();", "N\\A"),
        ("$x = new C; $y ? $x = new A : throw new C; $x->run();", "N\\A"),
        ("$x = new C; $y ? throw new C : $x = new A; $x->run();", "N\\A"),
        ("$z = $x ?? throw new C; $x->run();", "unknown"),
    ] {
        let src = format!("<?php\nnamespace N;\nclass A {{}}\nclass B {{}}\nclass C {{}}\nfunction f($x, $y) {{\n    {body}\n}}\n");
        let fa = php(&src);
        let read = fa.inferred_type_via_bag("x", at(&src, "$x->run", 0)).map_or_else(|| "unknown".to_string(), |t| fa.render_type(&t));
        assert_eq!(read, says, "{body}");
    }
}

/// A class's own type parameters are what the object asked is given for
/// them: by the arguments its type writes, or by what a class between
/// states (`@extends`, `@implements`, `@use`), in another file too.
#[cfg(feature = "php")]
#[test]
fn a_class_gives_its_parents_type_parameters() {
    let ws = Workspace::new(&[
        (
            "/w/Lib.php",
            r#"<?php
namespace Lib;
class Animal {}
class Dog extends Animal {}
class Cat extends Animal {}
/** @template T of Animal */
class Box {
    /** @var T */
    public $kept;
    /** @return T */
    public function get() {}
    /** @return T|null */
    public function maybe() {}
    /** @return list<T> */
    public function all() {}
    /** @return static */
    public function same() {}
    /** @return Bag<list<T>> */
    public function boxed() {}
}
/**
 * @template K
 * @template V
 * @extends Box<V>
 */
class Pair extends Box {
    /** @return K */
    public function key() {}
}
/** @template T */
class Bag {
    /** @return T */
    public function get() {}
}
/** @template T */
trait Makes {
    /** @return T */
    public function make() {}
}
/** @template T
 *  @extends \IteratorAggregate<int, T> */
interface Many extends \IteratorAggregate {}
"#,
        ),
        (
            "/w/App.php",
            r#"<?php
namespace App;
use Lib\{Box, Cat, Dog, Makes, Many, Pair};
/** @extends Box<Dog> */
class Kennel extends Box {
    public function mine() { return $this->get(); }
}
class Small extends Kennel {}
/** @extends Pair<Cat, Dog> */
class Both extends Pair {}
class Plain extends Box {}
class Maker {
    /** @use Makes<Dog> */
    use Makes;
}
/** @implements Many<Dog> */
class Pack implements Many { public function getIterator(): \Traversable {} }
class Take {
    /** @template T
     *  @param Box<T> $b
     *  @return T */
    public static function out($b) {}
}
/** @param Box<Cat> $box
 *  @param Pair<Cat, Dog> $pair */
function f($box, $pair, Kennel $kennel, Small $small, Both $both, Plain $plain, Maker $maker, Pack $pack) {
$it = $box->get();
$it = $box->kept;
$it = $box->maybe();
$it = $box->all()[0];
$it = $box->same()->get();
$it = $box->boxed()->get()[0];
$it = $pair->get();
$it = $pair->key();
$it = $kennel->get();
$it = $kennel->kept;
$it = $kennel->mine();
$it = $small->get();
$it = $both->get();
$it = $both->key();
$it = $plain->get();
$it = $maker->make();
$it = Take::out($box);
$it = Take::out($small);
foreach ($pack as $dog) {
$it = $dog;
}
}
"#,
        ),
    ]);
    assert_eq!(
        ws.held("/w/App.php"),
        [
            "Lib\\Cat", "Lib\\Cat", "Lib\\Cat|null", "Hopefully<Lib\\Cat>", "Lib\\Cat", "Hopefully<Lib\\Cat>", "Lib\\Dog", "Lib\\Cat", "Lib\\Dog", "Lib\\Dog", "Lib\\Dog",
            "Lib\\Dog", "Lib\\Dog", "Lib\\Cat", "Lib\\Animal", "Lib\\Dog", "Lib\\Cat", "Lib\\Dog", "Lib\\Dog",
        ]
    );
}

/// A class documented `@mixin C` answers with `C`'s members where it has
/// none of its own or its parents', typed as on itself, and is no `C`.
#[cfg(feature = "php")]
#[test]
fn a_mixin_answers_what_a_class_lacks() {
    let ws = Workspace::new(&[
        (
            "/w/Lib.php",
            "<?php
namespace Lib;
class Dog {}
/** @template T */
class Query {
    /** @return $this */
    public function where() {}
    /** @return T */
    public function first() {}
    public function name(): int {}
}
class Base { public function name(): Dog {} }
/** @template T
 * @mixin Query<T> */
class Relation extends Base {}
",
        ),
        (
            "/w/App.php",
            "<?php
namespace App;
use Lib\\{Dog, Relation};
/** @extends Relation<Dog> */
class Kids extends Relation {}
/** @param Relation<Dog> $rel */
function f($rel, Kids $kids) {
$it = $rel->first();
$it = $rel->where()->first();
$it = $rel->name();
$it = $kids->first();
$it = $kids->where();
if ($kids instanceof \\Lib\\Query) { return; }
$it = $kids;
}
",
        ),
    ]);
    assert_eq!(ws.held("/w/App.php"), ["Lib\\Dog", "Lib\\Dog", "Lib\\Dog", "Lib\\Dog", "App\\Kids", "App\\Kids"]);
    assert_eq!(ws.defs("/w/App.php", "$rel->first", 7), [site("Lib.php", 8, 20)]);
    assert_eq!(ws.defs("/w/App.php", "$rel->name", 7), [site("Lib.php", 11, 29)]);
}

/// What a class inherits comes before what any class above it mixes in, and
/// what it mixes in itself before what they do.
#[cfg(feature = "php")]
#[test]
fn a_nearer_mixin_comes_before_an_inherited_one() {
    let ws = Workspace::new(&[
        (
            "/w/Lib.php",
            "<?php
namespace Lib;
class Dog {}
class Cat {}
class Query {
    public function where(): Cat {}
    public function kept(): Cat {}
    public $row = new Cat;
}
class Builder {
    public function where(): Dog {}
}
/** @mixin Query */
interface Contract {}
class Base {
    public function kept(): Dog {}
    public Dog $row;
}
/** @mixin Builder */
class Relation extends Base implements Contract {}
/** @mixin Query */
trait Asks {}
class Kids extends Base { use Asks; }
",
        ),
        (
            "/w/App.php",
            "<?php
namespace App;
use Lib\\{Kids, Relation};
function f(Relation $rel, Kids $kids) {
$it = $rel->where();
$it = $rel->kept();
$it = $kids->kept();
$it = $kids->row;
$it = $kids->where();
}
",
        ),
    ]);
    assert_eq!(ws.held("/w/App.php"), ["Lib\\Dog", "Lib\\Dog", "Lib\\Dog", "Lib\\Dog", "Lib\\Cat"]);
    assert_eq!(ws.defs("/w/App.php", "$rel->where", 7), [site("Lib.php", 10, 20)]);
    assert_eq!(ws.defs("/w/App.php", "$kids->kept", 8), [site("Lib.php", 15, 20)]);
    assert_eq!(ws.defs("/w/App.php", "$kids->row", 8), [site("Lib.php", 16, 16)]);
}

/// The keys WordPress's comments list in braces are the array's: a
/// parameter's may be missing, a return's are there, and `...$0` is what
/// every entry holds.
#[cfg(feature = "php")]
#[test]
fn a_comment_lists_an_arrays_keys() {
    let fa = php(
        r#"<?php
class Post {}
/**
 * Asks.
 *
 * @param string|array $query {
 *     Optional. What to ask.
 *
 *     @type int    $id     The id.
 *                          Over two lines.
 *     @type Post[] $posts  Some posts.
 *     @type array  $date {
 *         @type string $after From when.
 *     }
 *     @type bool   $exact  Whether.
 * }
 * @param int $n How many.
 * @return array {
 *     What came.
 *
 *     @type Post $first The first.
 * }
 */
function ask($query, $n) {}
/**
 * @return array[] {
 *     @type array ...$0 {
 *         @type Post $post It.
 *     }
 * }
 */
function each_one() {}
/** @return array[] {
 *     @type Post $post It.
 * } */
function rows() {}
/** @return array|false { No keys. } */
function plain() {}
"#,
    );
    let param = |p: &str| fa.inferred_type_via_bag(p, tree_sitter::Point::new(23, 27)).map(|t| fa.render_type(&t));
    let returned = |f: &str| fa.sub_return_type_at_arity(f, None).map(|t| fa.render_type(&t));
    assert_eq!(
        param("query").as_deref(),
        Some("string|array{date?: array{after?: string, …}, exact?: bool, id?: int|float, posts?: array<int|float|string, Post>, …}")
    );
    assert_eq!(param("n").as_deref(), Some("int|float"));
    assert_eq!(returned("ask").as_deref(), Some("array{first: Post, …}"));
    assert_eq!(returned("each_one").as_deref(), Some("array<int|float|string, array{post: Post, …}>"));
    assert_eq!(returned("rows").as_deref(), Some("array<int|float|string, array{post: Post, …}>"));
    assert_eq!(returned("plain").as_deref(), Some("bool|array"));
}

/// Where a comment names some keys and says what the others hold, a named
/// key reads as its own line and any other, which may be missing, as the rest.
#[cfg(feature = "php")]
#[test]
fn the_other_keys_of_a_listed_array_hold_what_the_comment_says() {
    const SRC: &str = "<?php
class Post {}
/**
 * @return array {
 *     @type string $relation Joins them.
 *     @type array  ...$0 {
 *         @type Post $post It.
 *     }
 * }
 */
function clauses() {}
/** @return array{relation: string, ...<int, Post>} */
function spelled() {}
$it = clauses()['relation'];
$it = clauses()[0]['post'];
$it = spelled()['relation'];
$it = spelled()[3];
";
    let ws = Workspace::new(&[("/w/Ask.php", SRC)]);
    assert_eq!(ws.held("Ask.php"), ["string", "Hopefully<Post>", "string", "Hopefully<Post>"]);
}

/// `new Box($dog)` is a `Box<Dog>` where the constructor's documentation says
/// which argument is the class's type parameter; one the arguments do not
/// decide, or a child's, is the class alone.
#[cfg(feature = "php")]
#[test]
fn a_construction_gives_its_class_the_type_arguments_it_passes() {
    let ws = Workspace::new(&[
        (
            "/w/Lib.php",
            "<?php
namespace Lib;
class Dog {}
class Cat {}
/** @template T */
class Box {
    /** @param T $of */
    public function __construct($of) {}
    /** @return T */
    public function open() {}
    /** @param T $of */
    public static function make($of) { return new static($of); }
}
class Kennel extends Box {}
/** @template K
 * @template V */
class Map {
    /** @param array<K, V> $of */
    public function __construct(array $of = []) {}
    /** @return V */
    public function first() {}
}
/** @template T of Dog */
class Bare { public function __construct($of) {} }
",
        ),
        (
            "/w/App.php",
            "<?php
namespace App;
use Lib\\{Bare, Box, Cat, Dog, Kennel, Map};
/** @param Dog[] $dogs */
function f(array $dogs, $any) {
$it = new Box(new Dog);
$it = (new Box(new Cat))->open();
$it = (new Map($dogs))->first();
$it = new Map;
$it = new Box($any);
$it = new Kennel(new Dog);
$it = new Bare(new Dog);
}
",
        ),
    ]);
    assert_eq!(
        ws.held("/w/App.php"),
        ["Lib\\Box<Lib\\Dog>", "Lib\\Cat", "Lib\\Dog", "Lib\\Map", "Lib\\Box", "Lib\\Kennel", "Lib\\Bare"]
    );
}

/// A call through a value runs the callable the value holds: a closure, an
/// arrow function, a call taken with `...`.
#[cfg(feature = "php")]
#[test]
fn a_call_through_a_value_runs_what_it_holds() {
    const SRC: &str = r#"<?php
class Dog { public function same($x) { return $x; } public static function make(): Dog { return new Dog; } }
class Cat {}
function mk(): Dog { return new Dog; }
function second($x, $y) { return $y; }
$dog = new Dog;
$closure = function ($x) { return $x; };
$it = $closure(new Cat);
$arrow = fn() => new Cat;
$it = $arrow();
$declared = function (): Dog { };
$it = $declared();
$it = (fn($x) => $x)($dog);
$table = ['make' => fn() => new Cat];
$it = $table['make']();
$it = mk(...);
$named = mk(...);
$it = $named();
$method = $dog->same(...);
$it = $method(new Cat);
$static = Dog::make(...);
$it = $static();
$placed = second(...);
$it = $placed($dog, new Cat);
$again = $placed(...);
$it = $again(1, $dog);
"#;
    let ws = Workspace::new(&[("/w/Call.php", SRC)]);
    let cat = "Cat";
    let dog = "Dog";
    assert_eq!(ws.held("Call.php"), [cat, cat, dog, dog, cat, "callable", dog, cat, dog, cat, dog]);
}

/// Calling an object runs its `__invoke`, its parent's where it has none.
#[cfg(feature = "php")]
#[test]
fn calling_an_object_runs_its_invoke() {
    const SRC: &str = r#"<?php
class Cat {}
class Dog {}
class Same { public function __invoke($x) { return $x; } }
class Kid extends Same {}
class Maker { public function __invoke(): Dog { return new Dog; } }
class Uses { private Maker $m; public function go() { return ($this->m)(); } }
$o = new Kid;
$it = $o(new Cat);
$it = (new Maker)();
$it = (new Uses)->go();
$taken = $o(...);
$it = $taken(new Dog);
"#;
    let ws = Workspace::new(&[("/w/Call.php", SRC)]);
    assert_eq!(ws.held("Call.php"), ["Cat", "Dog", "Dog", "Dog"]);
}

/// A declared return is what a call gives; what it leaves out (a list's
/// contents, a class's type arguments) is read off the body, from another file
/// too.
#[cfg(feature = "php")]
#[test]
fn a_body_fills_in_what_its_declared_return_leaves_out() {
    const OWNER: &str = r#"<?php
class Dog {}
class Cat {}
/** @template T */
class Rel { /** @return T */ public function first() {} }
/** @template T
 * @extends Rel<T> */
class Many extends Rel { /** @param T $x */ public function __construct($x) {} }
class Owner {
  /** @template R
   * @param class-string<R> $c
   * @return Many<R> */
  public function has($c) {}
  public function dogs(): Many { return $this->has(Dog::class); }
  public function above(): Rel { return $this->has(Dog::class); }
  public function made(): Many { return new Many(new Dog); }
  public function maybe($x): ?Many { if ($x) { return null; } return $this->has(Dog::class); }
  public function either($x): Many|Cat { return $x ? new Cat : $this->has(Dog::class); }
  public function pair(): array { return [new Dog, new Cat]; }
  public function again($n): array { if ($n) { return $this->again($n - 1); } return [new Dog]; }
  /** @return array */
  public function keyed() { return ['a' => new Dog]; }
  public function nothing(): array { return []; }
  public function some(): array { if (unknown()) { return unknown(); } return [new Dog]; }
  public function yields(): iterable { yield new Dog; return [new Cat]; }
}
"#;
    const USE: &str = r#"<?php
$o = new Owner;
$it = $o->dogs();
$it = $o->dogs()->first();
$it = $o->above();
$it = $o->made();
$it = $o->maybe(1);
$it = $o->either(1);
$it = $o->pair()[1];
$it = $o->again(3)[0];
$it = $o->keyed()['a'];
$it = $o->nothing();
$it = $o->some();
$it = $o->yields();
"#;
    let ws = Workspace::new(&[("/w/Owner.php", OWNER), ("/w/Use.php", USE)]);
    let filled = ["Many<Dog>", "Dog", "Rel<Dog>", "Many<Dog>", "Many<Dog>|null", "Cat|Many<Dog>", "Cat", "Dog", "Dog"];
    assert_eq!(ws.held("Use.php"), [&filled[..], &["array", "array", "array|Traversable"]].concat());
}

/// A body is worked out for what its declared return leaves out, so where the
/// class takes no type arguments nothing it calls is asked.
#[cfg(feature = "php")]
#[test]
fn a_declared_return_that_leaves_nothing_out_asks_nothing_of_the_body() {
    const TYPES: &str = "<?php
class Dog {}
/** @template T */
class Box { /** @param T $x */ public function __construct($x) {} }
class Kennel {
  public function find() { return new Dog; }
  public function boxed() { return new Box(new Dog); }
}
";
    const OWNER: &str = "<?php
class Owner {
  public function dog(Kennel $k): Dog { return $k->find(); }
  public function box(Kennel $k): Box { return $k->boxed(); }
}
";
    const DOG: &str = "<?php
$it = (new Owner)->dog(new Kennel);
";
    const BOX: &str = "<?php
$it = (new Owner)->box(new Kennel);
";
    let asked = |file| {
        crate::util::ghost_stats::counted("consult.stored_answer", || {
            let ws = Workspace::new(&[("/w/types.php", TYPES), ("/w/Owner.php", OWNER), ("/w/dog.php", DOG), ("/w/box.php", BOX)]);
            let _once_each = crate::model::witnesses::ResolutionSession::enter(Some(&ws.idx));
            ws.held(file)
        })
    };
    // `new Owner`, `new Kennel`, the class `Dog` that is named, and `dog`; never `find`
    assert_eq!(asked("/w/dog.php"), (vec!["Dog".to_string()], 4));
    // the same four for `box`, and what it runs: `boxed`, on a `Kennel`, and the `new Box` in it
    assert_eq!(asked("/w/box.php"), (vec!["Box<Dog>".to_string()], 7));
}

/// What a callable written in a function captured is what a call of it
/// returns there.
#[cfg(feature = "php")]
#[test]
fn a_closure_returns_what_it_captured() {
    const SRC: &str = r#"<?php
class Dog {}
function by_use() { $dog = new Dog; $f = function () use ($dog) { return $dog; }; return $f(); }
function by_arrow(Dog $dog) { $f = fn() => $dog; return $f(); }
$it = by_use();
$it = by_arrow(new Dog);
"#;
    assert_eq!(Workspace::new(&[("/w/Call.php", SRC)]).held("Call.php"), ["Dog", "Dog"]);
}

/// A string literal is the text it spells, so one that names a class is
/// that class where a class is asked for; a string with a variable in it is
/// some string.
#[cfg(feature = "php")]
#[test]
fn a_string_literal_keeps_its_text() {
    const SRC: &str = r#"<?php
class Dog { static function make(): Cat { return new Cat; } }
class Cat {}
$c = 'Dog';
$it = $c;
$it = new $c;
$it = $c::make();
$it = "Dog";
$it = "a $c";
$it = "a {$c}";
$it = 'a $c';
$it = 'App\\Dog';
$it = "it's \$5";
$it = "line\n";
$it = 'a' . 'b';
$it = ['type' => 'post'];
"#;
    let want = [
        "'Dog'", "Dog", "Cat", "'Dog'", "string", "string", "'a $c'", "'App\\Dog'", "'it's $5'", "string", "string", "array{type: 'post'}",
    ];
    assert_eq!(Workspace::new(&[("/w/Text.php", SRC)]).held("Text.php"), want);
}

/// A type that names a callable says what calling it gives, and what a type
/// parameter in it is: read off the callable the call passes.
#[cfg(feature = "php")]
#[test]
fn a_written_callable_type_says_what_its_call_gives() {
    const LIB: &str = r#"<?php
namespace App;
class Cat {}
class Dog { function bark(): Cat { return new Cat; } }
class Cache {
  /**
   * @template TValue
   * @param string $key
   * @param \Closure(): TValue|callable(): TValue $make
   * @return TValue
   */
  function remember($key, $make) { return cached($key); }
  /** @return callable(int, mixed...): ?Dog */
  function maker() { return load(); }
}
"#;
    const USE: &str = r#"<?php
namespace App;
class Reads {
  /** @param \Closure(int $n, string=): Dog $make */
  function dog(\Closure $make) { return $make(1); }
  /** @param callable(Dog): static $next */
  function next(callable $next) { return $next(new Dog); }
  /** @param callable $any */
  function any($any) { return $any(); }
}
$r = new Reads;
$c = new Cache;
$it = $r->dog(load());
$it = $r->next(load());
$it = $r->any(load());
$it = $c->maker();
$it = $c->maker()(1);
$it = $c->remember('k', [new Dog, 'bark']);
$it = $c->remember('k', load());
"#;
    let ws = Workspace::new(&[("/w/Lib.php", LIB), ("/w/Use.php", USE)]);
    let (dog, cat) = ("App\\Dog", "App\\Cat");
    assert_eq!(
        ws.held("Use.php"),
        [dog, "App\\Reads", "unknown", "callable(int|float, …): App\\Dog|null", "App\\Dog|null", cat, "unknown"]
    );
}

/// The name an argument is passed by is that call's own: one written inside
/// the argument's value names an argument of the call there.
#[cfg(feature = "php")]
#[test]
fn a_named_argument_names_one_of_the_call_it_is_written_in() {
    const SRC: &str = r#"<?php
class Cat {}
class Dog {}
class Pick {
  /**
   * @template T
   * @param T $it
   * @return T
   */
  function same($it) { return $it; }
  /**
   * @template T
   * @param T $it
   * @return T
   */
  function second($of, $it) { return $it; }
}
$p = new Pick;
$it = $p->second($p->same(it: new Cat), new Dog);
$it = $p->second($p->same(new Cat), it: new Dog);
"#;
    assert_eq!(Workspace::new(&[("/w/Use.php", SRC)]).held("Use.php"), ["Dog", "Dog"]);
}

/// A callback whose return decides a type parameter runs on what its caller
/// is documented to pass it, however the callback is written: held in a
/// variable, named, or run by a function of its own over what that is given.
#[cfg(feature = "php")]
#[test]
fn a_callback_runs_on_what_its_caller_passes_it() {
    const SRC: &str = r#"<?php
namespace App;
class Dog { function bark(): Sound { return new Sound; } }
class Sound { function echo(): Echoed { return new Echoed; } }
class Echoed {}
function same($x) { return $x; }
function first($a, $b) { return $a; }
/**
 * @template TIn
 * @template TOut
 * @param callable(TIn): TOut $make
 * @param TIn $on
 * @return TOut
 */
function run(callable $make, $on) { return $make($on); }
/**
 * @template A
 * @template B
 * @template C
 * @param A $a
 * @param callable(A): B $ab
 * @param callable(B): C $bc
 * @return C
 */
function pipe($a, callable $ab, callable $bc) { return $bc($ab($a)); }
/**
 * @template TStart
 * @template TNext
 * @param callable(TStart|TNext, int): TNext $step
 * @param TStart $start
 * @return TStart|TNext
 */
function fold(callable $step, $start) { return $start; }
/**
 * @template T
 * @param callable(class-string): T $make
 * @return T
 */
function made(callable $make) { return $make(Dog::class); }
function ran($f) { return run($f, new Dog); }

$bark = fn ($d) => $d->bark();
$it = run($bark, new Dog);
$it = run('App\\same', new Dog);
$it = run(same(...), new Dog);
$it = run(fn ($d) => [$d, $d->bark()], new Dog);
$it = pipe(new Dog, $bark, fn ($s) => $s->echo());
$it = fold(fn ($all, $n) => $n, new Dog);
$it = fold('App\\first', new Dog);
$it = made(fn ($class) => $class);
$it = ran($bark);
"#;
    let ws = Workspace::new(&[("/w/Dog.php", SRC)]);
    assert_eq!(ws.held("/w/Dog.php"), ["App\\Sound", "App\\Dog", "App\\Dog", "array{App\\Dog, App\\Sound}", "App\\Echoed", "int|float|App\\Dog", "App\\Dog|…", "string", "App\\Sound"]);
}

/// A callback written as an argument is given what the documentation of the
/// callable it is passed to says: a class, the object itself, or a type
/// parameter the object or the other arguments decide. What the callback
/// returns then types with it.
#[cfg(feature = "php")]
#[test]
fn a_callbacks_parameters_are_what_its_caller_says_it_passes() {
    const LIB: &str = r#"<?php
namespace App;
class Dog { function bark(): Sound { return new Sound; } }
class Pup extends Dog {}
class Sound {}
/**
 * @template TKey
 * @template TValue
 */
class Items {
  /**
   * @param callable(TValue, TKey): bool $keep
   */
  function __construct(array $of = [], ?callable $keep = null) {}
  /** @param (callable(TValue, TKey): bool)|string|null $keep */
  function filter($keep = null) { return $this; }
  /**
   * @template TMade
   * @param callable(TValue): TMade $make
   * @return Items<TKey, TMade>
   */
  function map(callable $make) { return new static; }
  /**
   * @template TStart
   * @template TNext
   * @param callable(TStart|TNext, TValue): TNext $step
   * @param TStart $start
   * @return TStart|TNext
   */
  function reduce(callable $step, $start = null) { return $start; }
  /** @param callable(static, int): mixed $run */
  static function each(callable $run) {}
}
/** @extends Items<TKey, TValue>
 * @template TKey
 * @template TValue */
class Sorted extends Items {
  function filter($by = null) { return parent::filter($by); }
}
class Kennel {
  /** @param \Closure(Dog, string): void $setup */
  function __construct(\Closure $setup) {}
  /** @return Sorted<int, Pup> */
  function pups() { return load(); }
}
"#;
    const USE: &str = r#"<?php
namespace App;
$k = new Kennel(function ($dog, $name) {
$it = $dog;
$it = $name;
});
$k->pups()->filter(function ($pup, $key, $more) {
$it = $pup;
$it = $key;
$it = $more;
});
$k->pups()->filter(keep: function (Dog $pup) {
$it = $pup;
});
$it = $k->pups()->map(fn ($pup) => $pup->bark());
$it = $k->pups()->map(fn ($pup) => $pup->bark())->map(fn ($s) => [$s]);
$k->pups()->reduce(function ($all, $pup) {
$it = $all;
$it = $pup;
return $pup->bark();
}, new Dog);
Sorted::each(function ($items, $n) {
$it = $items;
$it = $n;
});
$k->pups()->unknown(function ($what) {
$it = $what;
});
$f = function ($what) {
$it = $what;
};
"#;
    let ws = Workspace::new(&[("/w/Lib.php", LIB), ("/w/Use.php", USE)]);
    let (dog, pup, sound) = ("App\\Dog", "App\\Pup", "App\\Sound");
    assert_eq!(
        ws.held("Use.php"),
        [
            dog,
            "string",
            pup,
            "int|float",
            "unknown",
            pup,
            "App\\Items<int|float, App\\Sound>",
            "App\\Items<int|float, array{App\\Sound}>",
            &format!("{dog}|{sound}"),
            pup,
            "App\\Sorted",
            "int|float",
            "unknown",
            "unknown",
        ]
    );
}

/// A function says it as a method does, under its namespace, to a callback
/// passed by place or by name; and what says it is listed nowhere.
#[cfg(feature = "php")]
#[test]
fn a_function_says_what_it_passes_to_a_callback() {
    const SRC: &str = r#"<?php
namespace App;
class Dog {}
/**
 * @template T
 * @param callable(T): mixed $f
 * @param array<T> $of
 */
function walk(callable $f, array $of) {}
/** @var Dog[] $dogs */
$dogs = load();
walk(function ($d) {
$it = $d;
}, $dogs);
\App\walk(function ($d) {
$it = $d;
}, of: $dogs);
walk(of: $dogs, f: function ($d) {
$it = $d;
});
"#;
    let ws = Workspace::new(&[("/w/Use.php", SRC)]);
    assert_eq!(ws.held("Use.php"), ["App\\Dog"; 3]);
    let fa = ws.idx.workspace_file_for_test(std::path::Path::new("/w/Use.php")).unwrap();
    let listed: Vec<_> = fa.symbols().every().filter(|s| matches!(s.kind, SymKind::Sub) && !s.hidden_in_outline()).map(|s| s.name.clone()).collect();
    assert_eq!(listed, ["walk", "{closure}", "{closure}", "{closure}"]);
}

/// A string names the function or the static method it is called as, a list
/// of an object or a class and a name that object's method, and `$o->$m()`
/// the method `$m` holds the name of.
#[cfg(feature = "php")]
#[test]
fn a_name_held_in_a_value_is_called() {
    const DOG: &str = r#"<?php
namespace App;
class Cat { function purr(): Cat { return $this; } }
class Dog { function bark(): Cat { return new Cat; } static function make(): Dog { return new Dog; } }
"#;
    const USE: &str = r#"<?php
namespace App;
class Pup extends Dog {
  static function make(): Cat { return new Cat; }
  function own() { $m = 'make'; return self::$m(); }
  function late() { $m = 'make'; return static::$m(); }
  function above() { $m = 'make'; return parent::$m(); }
}
function here(): Cat { return new Cat; }
function mk(): Dog { return new Dog; }
function apply($f) { return $f(); }
function on($o, $m) { return $o->$m(); }
function pair($o, $m) { return [$o, $m](); }
$d = new Dog;
$f = 'App\mk';
$it = $f();
$g = 'App\here';
$it = $g();
$h = 'App\Dog::make';
$it = $h();
$b = [$d, 'bark'];
$it = $b();
$it = ['App\Dog', 'make']();
$it = [Dog::class, 'make']();
$it = apply('App\mk');
$it = apply([$d, 'bark']);
$m = 'bark';
$it = $d->$m()->purr();
$it = on($d, 'bark');
$it = pair($d, 'bark');
$it = (unknown() ? 'App\mk' : [$d, 'bark'])();
$n = 'make';
$it = Dog::$n();
$p = new Pup;
$it = $p->own();
$it = $p->late();
$it = $p->above();
$it = apply('App\nope');
$it = apply([$d, 'nope']);
$it = apply([$d, 'bark', 1]);
"#;
    let ws = Workspace::new(&[("/w/Dog.php", DOG), ("/w/Use.php", USE)]);
    let (dog, cat) = ("App\\Dog", "App\\Cat");
    let want = [dog, cat, dog, cat, dog, dog, dog, cat, cat, cat, cat, "App\\Cat|App\\Dog", dog, cat, cat, dog];
    assert_eq!(ws.held("Use.php"), [&want[..], &["unknown"; 3]].concat());
}

/// A closure is run in the file that wrote it, wherever the call of it is.
#[cfg(feature = "php")]
#[test]
fn a_closure_passed_to_another_file_is_run() {
    const LIB: &str = r#"<?php
namespace App;
class Cat {}
class Dog { function bark(): Cat { return new Cat; } }
/** @template T */
class Lazy {
  /** @param \Closure(): T $make */
  function __construct(private \Closure $make) {}
  /** @return T */
  function get() { return ($this->make)(); }
}
class Cache {
  /**
   * @template TValue
   * @param \Closure(): TValue $make
   * @return TValue
   */
  function remember($key, $make) { return cached($key); }
  function on($pet, $does) { return $does($pet); }
  function same() { return fn($x) => $x; }
}
"#;
    const USE: &str = r#"<?php
namespace App;
function mk(): Dog { return new Dog; }
$c = new Cache;
$it = $c->remember('k', fn() => new Dog);
$it = $c->remember('k', function () { return new Dog; })->bark();
$it = $c->remember('k', mk(...));
$it = $c->on(new Dog, fn($pet) => $pet->bark());
$it = $c->same()(new Dog);
$l = new Lazy(fn() => new Dog);
$it = $l->get();
"#;
    let ws = Workspace::new(&[("/w/Lib.php", LIB), ("/w/Use.php", USE)]);
    let (dog, cat) = ("App\\Dog", "App\\Cat");
    assert_eq!(ws.held("Use.php"), [dog, cat, dog, cat, dog, dog]);
}

/// What a parameter declares holds inside the function whichever file calls
/// it: a value nobody knows reads as the declared type, and a known one that
/// fits as itself.
#[cfg(feature = "php")]
#[test]
fn a_declared_parameter_holds_for_a_call_from_another_file() {
    const LIB: &str = r#"<?php
class Cat {}
class Dog { function bark(): Cat { return new Cat; } }
class Pup extends Dog {}
class Reads {
  /** @param Dog $x */
  function said($x) { return $x; }
  function native(Dog $x) { return $x; }
  function bark(Dog $x) { return $x->bark(); }
  function maybe(?Dog $x) { return $x; }
  /** @param list<Dog> $all */
  function first(array $all) { return $all[0]; }
  function noted($x) { /** @var Dog $d */ $d = $x->owner(); return $d; }
}
"#;
    const USE: &str = r#"<?php
$r = new Reads;
$it = $r->said(load());
$it = $r->native(load());
$it = $r->native(new Pup);
$it = $r->native('text');
$it = $r->bark(load());
$it = $r->maybe(load());
$it = $r->first(load());
$it = $r->noted(load());
"#;
    let ws = Workspace::new(&[("/w/Lib.php", LIB), ("/w/Use.php", USE)]);
    assert_eq!(ws.held("Use.php"), ["Dog", "Dog", "Pup", "Dog", "Cat", "Dog|null", "Hopefully<Dog>", "Dog"]);
}

/// A target that takes an array apart by place reads the keys 0, 1, …,
/// whatever order the array names them in.
#[cfg(feature = "php")]
#[test]
fn a_place_of_a_list_target_is_a_number_key() {
    const SRC: &str = r#"<?php
class Cat {}
class Dog {
  /** @return array{0: Dog, 1: array{0: Cat}} */
  static function both() {}
}
[$a, [$b]] = Dog::both();
$it = $a;
$it = $b;
[$a, $b] = [1 => new Cat, 0 => new Dog];
$it = $a;
$it = $b;
[, $b] = [new Dog, new Cat];
$it = $b;
$all = [];
foreach (names() as $n) {
  [$a, $b] = Dog::both();
  $all[] = $a;
}
$it = $all;
"#;
    let ws = Workspace::new(&[("/w/Dog.php", SRC)]);
    assert_eq!(ws.held("Dog.php"), ["Dog", "Cat", "Dog", "Cat", "Cat", "list<Dog>"]);
}

/// `static<…>` is the class the method is called on, with those type
/// arguments in place of its own.
#[cfg(feature = "php")]
#[test]
fn static_with_type_arguments_replaces_the_receivers() {
    const LIB: &str = r#"<?php
class Dog {}
/**
 * @template K
 * @template V
 */
class Bag {
  /** @param array<K, V> $all */
  function __construct(array $all) {}
  /** @return static<int, K> */
  function keys() {}
  /** @return self<int, K> */
  function names() {}
  /** @return static<int, V>|null */
  function some() {}
  /** @return static<int, static<K, V>> */
  function parts() {}
  /** @return K */
  function key() {}
  /** @return V */
  function first() {}
}
/**
 * @template K
 * @template V
 * @extends Bag<K, V>
 */
class Sack extends Bag {}
"#;
    const USE: &str = r#"<?php
$dogs = ['rex' => new Dog];
$it = (new Bag($dogs))->keys()->first();
$it = (new Bag($dogs))->keys()->key();
$it = (new Bag($dogs))->keys()->keys()->first();
/** @var Sack<string, Dog> $sack */
$sack = load();
$it = $sack->keys();
$it = $sack->names();
$it = (new Bag($dogs))->some();
$it = (new Bag($dogs))->parts()->first()->first();
"#;
    let ws = Workspace::new(&[("/w/Bag.php", LIB), ("/w/Use.php", USE)]);
    assert_eq!(
        ws.held("Use.php"),
        ["string", "int|float", "int|float", "Sack<int|float, string>", "Bag<int|float, string>", "Bag<int|float, Dog>|null", "Dog"]
    );
}

/// A `case` starts from the value the `switch` was entered with, or from the
/// case above it that runs on into it, and past the `switch` stands what each
/// way out of it left. A `default` runs where nothing else does, wherever it
/// is written.
#[cfg(feature = "php")]
#[test]
fn a_php_case_starts_from_the_switch() {
    const SRC: &str = r#"<?php
class Dog {} class Cat {} class Hen {}
$q = new Dog;
switch (a()) {
case 1:
  $q = new Cat;
  break;
case 2:
$it = $q;
  $q = new Hen;
case 3:
$it = $q;
}
$it = $q;
$q = new Dog;
switch (a()) {
default: exit;
case 1: $q = new Cat; break;
case 2: { $q = new Hen; break; }
}
$it = $q;
$q = new Dog;
switch (a()) {
case 1: if (b()) { $q = new Cat; break; }
default: exit;
}
$it = $q;
$q = new Dog;
foreach (all() as $a) {
  switch ($a):
  case 1: $q = new Cat; continue 2;
  default: $q = new Hen;
  endswitch;
$it = $q;
}
"#;
    let ws = Workspace::new(&[("/w/Dog.php", SRC)]);
    assert_eq!(ws.held("Dog.php"), ["Dog", "Dog|Hen", "Cat|Dog|Hen", "Cat|Hen", "Cat", "Hen"]);
}

/// A comment's condition an argument may pass or fail gives either branch:
/// one that may be null, or one of two classes, is not one that fails.
#[cfg(feature = "php")]
#[test]
fn a_condition_some_of_the_argument_passes_gives_either_branch() {
    const SRC: &str = r#"<?php
class Dog {} class Cat {}
class Db {
  /** @return ($q is string ? Dog : Cat) */
  function of($q) {}
  /** @return ($q is Dog ? Dog : null) */
  function dog($q) {}
  /** @return ($q is class-string ? Dog : Cat) */
  function named($q) {}
}
/** @var Db $db */
$db = load();
/** @var string|null $text */
$text = load();
/** @var Dog|Cat $pet */
$pet = load();
/** @var class-string<Dog>|null $class */
$class = load();
$it = $db->of($text);
$it = $db->of('x');
$it = $db->of(null);
$it = $db->dog($pet);
$it = $db->dog(new Dog);
$it = $db->dog(new Cat);
$it = $db->named($class);
"#;
    let ws = Workspace::new(&[("/w/Db.php", SRC)]);
    assert_eq!(ws.held("Db.php"), ["Cat|Dog", "Dog", "Cat", "Dog|null", "Dog", "null", "Cat|Dog"]);
}

/// A call that names its own namespace's function by its bare name is a use
/// of it, from any file of the namespace.
#[cfg(feature = "php")]
#[test]
fn a_bare_call_is_a_use_of_its_namespaces_function() {
    let ws = Workspace::new(&[
        ("/w/a.php", "<?php\nnamespace App;\nfunction helper() { return 1; }\n"),
        ("/w/b.php", "<?php\nnamespace App;\nhelper();\n"),
        ("/w/c.php", "<?php\nnamespace Other;\nfunction helper() { return 1; }\nhelper();\n"),
    ]);
    assert_eq!(ws.renames("a.php", "helper", 0), [site("a.php", 2, 9), site("b.php", 2, 0)]);
}

/// A drop-in replaces the default file where the site has one: which of the
/// two a run loads is not known, so a call shows both.
#[cfg(feature = "php")]
mod several_files_may_declare_a_function {
    use super::*;

    const USE: (&str, &str) = (
        "/w/use.php",
        "<?php\nif (file_exists(DIR . '/drop-in.php')) { require DIR . '/drop-in.php'; }\nelse { require __DIR__ . '/cache.php'; }\n$c = cache_init();\necho $c;\necho LIMIT;\n",
    );
    const CACHE: (&str, &str) = ("/w/cache.php", "<?php\nfunction cache_init(): int { return 1; }\nconst LIMIT = 1;\n");
    const DROP_IN: (&str, &str) = ("/w/drop-in.php", "<?php\n\nfunction cache_init(): string { return 'r'; }\nconst LIMIT = 'none';\n");

    #[test]
    fn a_call_and_a_constant_land_in_each() {
        let ws = Workspace::new(&[USE, CACHE, DROP_IN]);
        assert_eq!(ws.defs("use.php", "cache_init", 0), [site("cache.php", 1, 9), site("drop-in.php", 2, 9)]);
        assert_eq!(ws.defs("use.php", "LIMIT", 0), [site("cache.php", 2, 6), site("drop-in.php", 3, 6)]);
    }

    /// Each says what it gives, and neither is proof of what a run gives.
    #[test]
    fn a_call_is_typed_by_all_of_them() {
        let ws = Workspace::new(&[USE, CACHE, DROP_IN]);
        let held = ws.ask("use.php", "$c;", 0, |set| {
            let at = crate::model::witnesses::ReadPoint::position(set.cursor());
            let ty = set.origin_analysis().variable_type_whole("c", at, set.scoped_index());
            crate::model::file_analysis::format_inferred_type(&ty.unwrap())
        });
        assert_eq!(held, "Numeric|String|…");
    }

    #[test]
    fn signature_help_shows_what_each_takes() {
        let ws = Workspace::new(&[
            ("/w/a.php", "<?php\nfunction put($key) {}\n"),
            ("/w/b.php", "<?php\nfunction put($key, $group) {}\n"),
            ("/w/run.php", "<?php\nrequire __DIR__ . \"/$driver.php\";\nput(1);\n"),
        ]);
        let taken: Vec<usize> = ws.ask("run.php", "put(1)", 0, |set| {
            let shown = set.origin_analysis().signatures_at(set.cursor(), "put", set.scoped_index());
            shown.iter().map(|s| s.params.len()).collect()
        });
        assert_eq!(taken, [1, 2]);
    }

    /// The default a file declares when nothing else has comes first.
    #[test]
    fn a_file_s_own_default_lands_with_what_may_replace_it() {
        let own = "<?php\nrequire $dir . '/plugin.php';\nif (!function_exists('user')) {\n    function user(): array { return []; }\n}\nuser();\n";
        let ws = Workspace::new(&[("/w/own.php", own), ("/w/plugin.php", "<?php\nfunction user(): string { return ''; }\n")]);
        assert_eq!(ws.defs("own.php", "user();", 0), [site("own.php", 3, 13), site("plugin.php", 1, 9)]);
    }

    #[test]
    fn a_function_of_another_program_is_not_offered() {
        let ws = Workspace::new(&[USE, CACHE, DROP_IN, ("/w/other.php", "<?php\nfunction cache_init(): float { return 1.5; }\n")]);
        assert_eq!(ws.defs("use.php", "cache_init", 0), [site("cache.php", 1, 9), site("drop-in.php", 2, 9)]);
    }
}
