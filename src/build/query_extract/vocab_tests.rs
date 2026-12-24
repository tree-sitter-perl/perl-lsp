use super::*;
use crate::build::packs::{cmake_pack, cpp_pack, perl_pack, php_pack, python_pack, r_pack};
use crate::build::query_extract::{extract, LangPack};

fn bundled() -> Vec<(&'static str, LangPack, tree_sitter::Language)> {
    vec![
        ("perl", perl_pack(), ts_parser_perl::LANGUAGE.into()),
        ("cpp", cpp_pack(), tree_sitter_cpp::LANGUAGE.into()),
        ("python", python_pack(), tree_sitter_python::LANGUAGE.into()),
        ("r", r_pack(), tree_sitter_r::LANGUAGE.into()),
        ("cmake", cmake_pack(), tree_sitter_cmake::LANGUAGE.into()),
        ("php", php_pack(), tree_sitter_php::LANGUAGE_PHP.into()),
    ]
}

/// Every capture a bundled document uses is in the vocabulary, and the
/// enum spells it back exactly: `parse` and `Display` are one table. One
/// test per document: each compiles a whole query, and they run side by side.
fn speaks_the_vocabulary(wanted: &str) {
    for (lang, pack, language) in bundled().into_iter().filter(|(lang, ..)| *lang == wanted) {
        let query = tree_sitter::Query::new(&language, pack.query_source).unwrap();
        for name in query.capture_names() {
            if name.starts_with('_') {
                continue;
            }
            // A namespace is the pack's own word: it names one the pack declares.
            if let Some(rest) = name.strip_prefix("space.") {
                let space = rest.rsplit_once('.').filter(|(_, m)| SpaceMark::parse(m).is_some()).map_or(rest, |(s, _)| s);
                assert!(pack.member_spaces.id_of(space).is_some(), "{lang}: @{name} names a declared namespace");
                continue;
            }
            let cap = Capture::parse(name).unwrap_or_else(|e| panic!("{lang}: {e}"));
            assert_eq!(cap.to_string(), *name, "{lang}: @{name} round-trips");
        }
    }
}

#[test]
fn the_perl_document_speaks_the_vocabulary() {
    speaks_the_vocabulary("perl");
}

#[test]
fn the_cpp_document_speaks_the_vocabulary() {
    speaks_the_vocabulary("cpp");
}

#[test]
fn the_python_document_speaks_the_vocabulary() {
    speaks_the_vocabulary("python");
}

#[test]
fn the_r_document_speaks_the_vocabulary() {
    speaks_the_vocabulary("r");
}

#[test]
fn the_cmake_document_speaks_the_vocabulary() {
    speaks_the_vocabulary("cmake");
}

#[test]
fn the_php_document_speaks_the_vocabulary() {
    speaks_the_vocabulary("php");
}

/// The query engine compares the matches it holds open with each other, so a
/// pattern that leaves one open per item of a list (an item, then a sibling
/// after it) costs the square of the list. Here 200 items need no more than
/// 32 open.
fn holds_few_matches_open(wanted: &str, src: &str) {
    use tree_sitter::StreamingIterator;
    let (_, pack, language) = bundled().into_iter().find(|(lang, ..)| *lang == wanted).unwrap();
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&language).unwrap();
    let tree = parser.parse(src, None).unwrap();
    assert!(!tree.root_node().has_error());
    let query = tree_sitter::Query::new(&language, pack.query_source).unwrap();
    let mut cursor = tree_sitter::QueryCursor::new();
    cursor.set_match_limit(32);
    let mut matches = cursor.matches(&query, tree.root_node(), src.as_bytes());
    while matches.next().is_some() {}
    drop(matches);
    assert!(!cursor.did_exceed_match_limit(), "{wanted}: more than 32 matches open at once");
}

#[test]
fn a_parameter_list_holds_no_match_open_per_parameter() {
    let params: Vec<String> = (0..200).map(|i| format!("p{i}: int = {i}")).collect();
    holds_few_matches_open("python", &format!("def f({}):\n    return p1\n", params.join(", ")));
}

#[test]
fn a_python_chain_holds_no_match_open_per_clause() {
    let clauses: String = (1..=200).map(|i| format!("elif x == {i}:\n    y = {i}\n")).collect();
    holds_few_matches_open("python", &format!("if x == 0:\n    y = 0\n{clauses}"));
}

#[test]
fn a_php_chain_holds_no_match_open_per_clause() {
    let clauses: String = (1..=200).map(|i| format!(" elseif ($x == {i}) {{ $y = {i}; }}")).collect();
    holds_few_matches_open("php", &format!("<?php\nif ($x == 0) {{ $y = 0; }}{clauses}\n"));
}

/// Each bundled document has its own test above.
#[test]
fn every_bundled_document_has_a_vocabulary_test() {
    let tested = ["perl", "cpp", "python", "r", "cmake", "php"];
    for (lang, ..) in bundled() {
        assert!(tested.contains(&lang), "{lang}: add a `the_{lang}_document_speaks_the_vocabulary` test");
    }
}

/// A capture outside the vocabulary fails the compile, so a document typo
/// is an error instead of a silently inert pattern.
#[test]
fn unknown_capture_fails_the_load() {
    let pack = LangPack {
        query_source: "(subroutine_declaration_statement name: (_) @def.subroutine.name) @def.subroutine",
        ..perl_pack()
    };
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse("sub f {}", None).unwrap();
    let err = extract(&tree, b"sub f {}", &pack).unwrap_err();
    assert!(err.contains("unknown capture @def.subroutine"), "{err}");
}

/// `_`-prefixed captures are predicate-only: they map to nothing and the
/// rest of the pattern extracts as usual.
#[test]
fn predicate_only_captures_are_skipped() {
    let table = capture_table(&["def.sub", "_const", "def.sub.name"], &crate::model::file_analysis::MemberSpaces::PER_FAMILY).unwrap();
    assert_eq!(
        table,
        vec![
            Some(Capture::Def { kind: DefCap::Sub, part: DefPart::Node }),
            None,
            Some(Capture::Def { kind: DefCap::Sub, part: DefPart::Name }),
        ]
    );
}

/// A mark spelled like an attribute means that attribute's flag, so the
/// two ways a document states one fact cannot drift apart.
#[test]
fn a_mark_spelled_as_an_attribute_mints_that_attribute() {
    use crate::model::file_analysis::SymbolFlags;
    for &mark in MarkCap::ALL {
        if let Ok(flag) = SymbolFlags::try_from(mark.spelling()) {
            assert_eq!(mark.flag(), flag, "@mark.{mark}");
        }
    }
}

#[test]
fn malformed_names_do_not_parse() {
    for name in ["def", "def.sub.name.x", "scope.", "import.", "ref", "expr.lit.float", "flow"] {
        assert!(Capture::parse(name).is_err(), "@{name} must not parse");
    }
}

/// A link names a node one level from its pattern's `@link.from.<walk>`; a
/// pattern that links without one fails the compile instead of recording
/// nothing.
#[test]
fn a_link_without_its_from_fails_the_load() {
    let err = load_err("(subroutine_declaration_statement)\n(subroutine_declaration_statement name: (_) @link.name)");
    assert!(err.contains("line 2: a pattern with @link.<rel> needs exactly one @link.from.<walk>"), "{err}");
}

/// A walk starts at its root capture, so links for a walk whose root the
/// document never captures have no reader and fail the compile.
#[test]
fn a_walk_without_its_root_fails_the_load() {
    let err = load_err("(subroutine_declaration_statement name: (_) @link.name) @link.from.ool");
    assert!(err.contains("@link.from.ool links for a walk whose root @ool.def"), "{err}");
}

/// The bare `@link.from` no longer parses: every link names its walk.
#[test]
fn a_from_names_its_walk() {
    assert!(Capture::parse("link.from").is_err());
    assert_eq!(Capture::parse("link.from.ool"), Ok(Capture::LinkFrom(LinkWalk::Ool)));
}

fn load_err(query_source: &'static str) -> String {
    let pack = LangPack { query_source, ..perl_pack() };
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse("sub f {}", None).unwrap();
    extract(&tree, b"sub f {}", &pack).unwrap_err()
}

/// A node written with a fourth capture fails the load: tree-sitter would
/// drop it without a word.
#[test]
fn a_fourth_capture_on_one_node_fails_the_load() {
    let err = load_err("(subroutine_declaration_statement\n  name: (_) @def.sub.name @_a @_b @_c) @def.sub");
    assert!(err.contains("line 2: a node holds at most three captures"), "{err}");
    assert!(crate::build::query_predicates::check_source("(x) @a @b @c ; @d @e\n(y \"@q @r\" @s) @t").is_ok());
}

/// A capture on a group or an alternation lands on the first step inside
/// it, so it stacks on that node's own captures; a predicate's `@`
/// arguments add none.
#[test]
fn a_capture_stacks_on_the_first_step_of_its_group() {
    use crate::build::query_predicates::check_source;
    let line = |src: &str| check_source(src).unwrap_err();
    assert!(line("((x) @a @b @c (y)) @d").contains("line 1"), "a group's capture");
    assert!(line("[(x) (y) @a @b @c]\n@d").contains("line 2"), "an alternation's, on each branch");
    assert!(line("(x) @a@b@c@d").contains("line 1"), "a capture name ends where tree-sitter's does");
    assert!(check_source("((x) @a @b (y) @c @d @e) @f").is_ok(), "only the first child takes it");
    assert!(check_source("((x) @a (#eq? @a @b @c @d))").is_ok(), "predicate arguments");
    assert!(check_source("(x) @a ;\"@b @c @d\n(y \"\\\"@e @f @g @h\")").is_ok(), "comments and escapes");
}

/// A namespace mark sits on what it is said of, as the document writes the
/// step: an operator's (`.forward`, `.spelled`) on the token it spells, a
/// member name's (`.illegal`) on the node that names the member. A mark
/// anywhere else fails the load instead of being read nowhere.
#[test]
fn a_space_mark_sits_on_what_it_is_said_of() {
    let load = |query_source: &'static str| {
        let pack = LangPack { query_source, ..php_pack() };
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&tree_sitter_php::LANGUAGE_PHP.into()).unwrap();
        let tree = parser.parse("<?php", None).unwrap();
        extract(&tree, b"<?php", &pack).map(|_| ())
    };
    let err = load("(member_access_expression\n  name: (name) @space.method.forward)").unwrap_err();
    assert!(err.contains("line 2: @space.method.forward is on a node, but a .forward mark goes on a token the document spells"), "{err}");
    let err = load("[\"->\" \"?->\"] @space.property.illegal").unwrap_err();
    assert!(err.contains(".illegal mark goes on a node"), "{err}");
    assert!(load("(scoped_property_access_expression name: (_) @space.static_property.spelled)").is_err(), "a wildcard is a node");
    assert_eq!(load("(\"::\" @space.static_property.spelled (#set! member.word \"class\"))"), Ok(()));
    assert_eq!(load("(member_access_expression name: (name) @space.property @space.static_property.illegal)"), Ok(()));
    for &mark in SpaceMark::ALL {
        let misplaced = match mark.sits_on() {
            crate::build::query_predicates::StepShape::Node => format!("\"->\" @space.property.{mark}"),
            crate::build::query_predicates::StepShape::Spelled => format!("(name) @space.property.{mark}"),
        };
        assert!(load(Box::leak(misplaced.into_boxed_str())).is_err(), ".{mark} misplaced");
    }
}
