use super::*;
use crate::build::packs::{cmake_pack, cpp_pack, perl_pack, php_pack, python_pack, r_pack};

/// The path of every load in `src`, as it prints.
#[cfg(feature = "php")]
fn php_loads(src: &str) -> Vec<String> {
    let php = crate::build::language_driver::LanguageRegistry::compiled().for_id("php").unwrap();
    php.analyze(src).file_loads.iter().map(|l| l.path.to_string()).collect()
}

#[cfg(feature = "php")]
#[test]
fn a_path_is_read_as_far_as_the_source_fixes_it() {
    let src = r#"<?php
require __DIR__ . '/one.php';
require_once(__DIR__ . "/two.php");
include dirname(__FILE__) . '/three.php';
include_once dirname(__DIR__, 2) . '/four.php';
require \dirname(dirname(__FILE__)) . '/five.php';
require 'lib/six.php';
require ABSPATH . WPINC . '/seven.php';
require "$dir/eight.php";
require ABSPATH . /* why */ 'nine.php';
require $file;
require ABSPATH . '.php';
"#;
    assert_eq!(
        php_loads(src),
        [
            "<here>/one.php",
            "<here>/two.php",
            "<here>/…/../three.php",
            "<here>/../../four.php",
            "<here>/…/../../five.php",
            "lib/six.php",
            "…/seven.php",
            "…/eight.php",
            "…nine.php",
        ]
    );
}

#[test]
fn only_a_path_fixed_from_here_is_one_file() {
    let dir = std::path::Path::new("/p/src");
    let beside = StringPattern::here().then(&StringPattern::text("/a.php"));
    assert_eq!(beside.file_from(dir), Some("/p/src/a.php".into()));
    assert_eq!(StringPattern::gap().then(&StringPattern::text("/a.php")).file_from(dir), None);
    assert_eq!(StringPattern::text("a.php").file_from(dir), None);
}

#[test]
fn bundled_path_documents_compile() {
    for (id, pack, language) in [
        ("perl", perl_pack(), Language::from(ts_parser_perl::LANGUAGE)),
        ("php", php_pack(), tree_sitter_php::LANGUAGE_PHP.into()),
        ("python", python_pack(), tree_sitter_python::LANGUAGE.into()),
        ("cpp", cpp_pack(), tree_sitter_cpp::LANGUAGE.into()),
        ("r", r_pack(), tree_sitter_r::LANGUAGE.into()),
        ("cmake", cmake_pack(), tree_sitter_cmake::LANGUAGE.into()),
    ] {
        if let Err(e) = compile(&language, pack.paths_source) {
            panic!("queries/{id}/paths.scm: {e}");
        }
    }
}
