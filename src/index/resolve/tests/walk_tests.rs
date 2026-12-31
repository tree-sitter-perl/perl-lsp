//! What one find-references walk reads: which receivers need a file's
//! witnesses, and which answers its files share.

use super::refs_tests::parse;
use crate::model::file_analysis::{FileAnalysis, Ref, Residency};

fn call<'a>(fa: &'a FileAnalysis, method: &str) -> &'a Ref {
    fa.refs().iter().find(|r| r.member_site().is_some() && r.target_name == method).unwrap_or_else(|| panic!("a call of `{method}`"))
}

/// The classes `method`'s receiver is typed as by a copy with no witnesses.
fn classes_without_the_bag(fa: &FileAnalysis, method: &str) -> Vec<String> {
    let mut stripped = fa.clone();
    stripped.evict_to(Residency::RowsOnly);
    let r = call(&stripped, method);
    stripped.receiver_classes(r, None, crate::model::file_analysis::ReceiverPolicy::Edge).anywhere().map(str::to_string).collect()
}

#[cfg(feature = "php")]
#[test]
fn a_php_class_token_types_its_receiver_without_the_bag() {
    let src = r#"<?php
namespace App;
use Lib\Arr;
class K extends Base {
    function f($x) { Arr::wrap(1); self::own(); parent::up(); static::late(); $x->var(); }
}
"#;
    let path = std::path::Path::new("/walk/K.php");
    let fa = crate::build::language_driver::LanguageRegistry::compiled().for_path(path).unwrap().analyze_with_path(src, Some(path));
    for (method, class) in [("wrap", "Lib\\Arr"), ("own", "App\\K"), ("up", "App\\Base")] {
        assert!(fa.receiver_is_spelled(call(&fa, method)), "`{method}`'s receiver is a class token");
        assert_eq!(classes_without_the_bag(&fa, method), [class]);
    }
    // `static` is whatever class the call was made on, `$x` a value.
    for method in ["late", "var"] {
        assert!(!fa.receiver_is_spelled(call(&fa, method)), "`{method}`'s receiver is typed by the bag");
    }
}

#[test]
fn a_perl_bareword_types_its_receiver_without_the_bag_unless_a_sub_has_its_name() {
    let fa = parse("package P;\nsub app { return Srv->new }\nLib->mk;\napp->routes;\nmy $o = Lib->mk;\n$o->var;\n1;\n");
    assert!(fa.receiver_is_spelled(call(&fa, "mk")));
    assert_eq!(classes_without_the_bag(&fa, "mk"), ["Lib"]);
    for method in ["routes", "var"] {
        assert!(!fa.receiver_is_spelled(call(&fa, method)), "`{method}`'s receiver is typed by the bag");
    }
}

/// Class names are identities in every php file, so what `Maker::make`
/// returns is worked out for the first file that asks and read by the rest,
/// which is asked nothing more: `Made` takes no type arguments to fill in.
/// On a worker of the pool the walk reads all its files itself.
#[cfg(all(feature = "php", feature = "python"))]
#[test]
fn a_walk_over_php_files_works_out_a_shared_receiver_once() {
    use super::construction_tests::Ws;
    use crate::index::resolve::OverrideScope;
    use crate::model::witnesses::ResolutionSession;
    let ws = Ws::new("walk", &[
        ("Maker.php", "<?php\nnamespace L;\nclass Maker { static function make() { return new Made(); } }\n"),
        ("Made.php", "<?php\nnamespace L;\nclass Made { function go() {} }\n"),
        ("A.php", "<?php\nnamespace A;\nuse L\\Maker;\nMaker::make()->go();\n"),
        ("B.php", "<?php\nnamespace B;\nuse L\\Maker;\nMaker::make()->go();\n"),
        ("C.php", "<?php\nnamespace C;\nuse L\\Maker;\nMaker::make()->go();\n"),
    ]);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    let (sites, stats) = pool.install(|| {
        let _session = ResolutionSession::enter(Some(&ws.idx));
        let sites = ws.ask("Made.php", "go()", 0, OverrideScope::Dispatch, |set| ws.sites(set.references()));
        (sites, ResolutionSession::stats().expect("the session is open"))
    });
    let at = |file: &str, row| (file.to_string(), row);
    assert_eq!(sites, [at("A.php", 3), at("B.php", 3), at("C.php", 3), at("Made.php", 2)]);
    assert_eq!((stats.consults, stats.hits), (1, 2), "`Maker::make` consulted once and read twice more, and what `new Made` is made with never asked");
}

/// A call whose receiver is typed by a dependency nobody loaded yet is a
/// reference like any other: a walk that waits asks for the dependency and
/// lists the call, where one that does not wait can only leave it out.
#[test]
fn a_waiting_walk_lists_a_call_typed_by_a_dependency_not_loaded_yet() {
    use crate::index::open_docs::{FileKey, OpenDocs};
    use crate::index::resolve::{resolve, OverrideScope};
    use crate::util::canonical_path::{CanonicalPath, WorkspaceRoot};
    let base = std::env::temp_dir().join(format!("pl-walk-waits-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("lib")).unwrap();
    std::fs::create_dir_all(base.join("proj")).unwrap();
    let base = CanonicalPath::resolve(base).into_path_buf();
    std::fs::write(base.join("lib/Maker.pm"), "package Maker;\nsub make { return Mine->new }\n1;\n").unwrap();

    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.set_search_roots_for_test(&[base.join("lib")]);
    idx.set_workspace_root(Some(&WorkspaceRoot::resolve(base.join("proj"))));
    idx.wait_idle();
    let mine = parse("package Mine;\nsub new { bless {}, shift }\nsub go { 1 }\n1;\n");
    let user = parse("package User;\nMaker->make->go;\n1;\n");
    idx.register_workspace_module(base.join("proj/Mine.pm"), std::sync::Arc::new(mine.clone()));
    idx.register_workspace_module(base.join("proj/User.pm"), std::sync::Arc::new(user));

    let docs = OpenDocs::new();
    let origin = FileKey::Path(CanonicalPath::resolve(base.join("proj/Mine.pm")));
    let rows = || {
        let set = resolve(&docs, &mine, origin.clone(), tree_sitter::Point::new(2, 5), Some(&idx), OverrideScope::default());
        set.references().iter().map(|l| l.span.start.row).collect::<Vec<_>>()
    };
    assert_eq!(rows(), [2], "only the declaration: `Maker` has not landed");
    assert_eq!(idx.waiting(rows), [2, 1], "the walk asked for `Maker` and waited");
    let _ = std::fs::remove_dir_all(&base);
}

/// Nine files are more than one thread takes at a time. Each file's calls are
/// listed once, a file whose receiver is another class's not at all, and the
/// asking thread's session works out no receiver itself.
#[cfg(feature = "php")]
#[test]
fn a_walk_over_many_files_lists_each_files_calls() {
    use super::construction_tests::Ws;
    use crate::index::resolve::OverrideScope;
    use crate::model::witnesses::ResolutionSession;
    const CALLS: &str = "<?php\nnamespace A;\nuse L\\Maker;\nMaker::make()->go();\nMaker::make()->go();\n";
    const OTHER: &str = "<?php\nnamespace A;\nuse L\\Maker;\nMaker::other()->go();\n";
    let ws = Ws::new("many", &[
        ("Maker.php", "<?php\nnamespace L;\nclass Maker { static function make() { return new Made(); } static function other() { return new Other(); } }\n"),
        ("Made.php", "<?php\nnamespace L;\nclass Made { function go() {} }\n"),
        ("Other.php", "<?php\nnamespace L;\nclass Other { function go() {} }\n"),
        ("u1.php", CALLS),
        ("u2.php", OTHER),
        ("u3.php", CALLS),
        ("u4.php", CALLS),
        ("u5.php", OTHER),
        ("u6.php", CALLS),
        ("u7.php", CALLS),
    ]);
    let _session = ResolutionSession::enter(Some(&ws.idx));
    let sites = ws.ask("Made.php", "go()", 0, OverrideScope::Dispatch, |set| ws.sites(set.references()));
    let mut want = vec![("Made.php".to_string(), 2)];
    for file in ["u1.php", "u3.php", "u4.php", "u6.php", "u7.php"] {
        want.extend([(file.to_string(), 3), (file.to_string(), 4)]);
    }
    assert_eq!(sites, want);
    let stats = ResolutionSession::stats().expect("the session is open");
    assert_eq!(stats.consults, 0, "each part asks in a session of its own");
}
