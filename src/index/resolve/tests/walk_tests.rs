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
    stripped.receiver_classes(r, None, crate::model::file_analysis::ReceiverPolicy::Edge).into_iter().collect()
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
/// returns is worked out for the first file that asks and read by the rest.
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
    let _session = ResolutionSession::enter(Some(&ws.idx));
    let sites = ws.ask("Made.php", "go()", 0, OverrideScope::Dispatch, |set| ws.sites(set.references()));
    let at = |file: &str, row| (file.to_string(), row);
    assert_eq!(sites, [at("A.php", 3), at("B.php", 3), at("C.php", 3), at("Made.php", 2)]);
    let stats = ResolutionSession::stats().expect("the session is open");
    assert_eq!((stats.consults, stats.hits), (1, 2), "`Maker::make` consulted once, read twice more");
}
