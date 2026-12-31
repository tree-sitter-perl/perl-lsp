use super::*;

fn parse(source: &str) -> tree_sitter::Tree {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    parser.parse(source, None).unwrap()
}

/// `$v0 . $v1 . …`: each level holds the ones to its left.
fn chain(n: usize) -> String {
    let names: Vec<String> = (0..n).map(|i| format!("$v{i}")).collect();
    format!("{};\n", names.join(" . "))
}

/// Each `.` of a chain 200 deep, three windows of it, matches once, the
/// outermost level first.
#[test]
fn a_chain_deeper_than_a_window_matches_each_level_once() {
    let source = chain(200);
    let tree = parse(&source);
    let query = Query::new(&ts_parser_perl::LANGUAGE.into(), "(binary_expression left: (_) \".\" right: (_) @r)").unwrap();
    let mut rights = Vec::new();
    each_match(&query, tree.root_node(), source.as_bytes(), From::Tree, |m| {
        rights.push(m.captures()[0].node.utf8_text(source.as_bytes()).unwrap().to_string());
    });
    rights.sort_by_key(|r| r[2..].parse::<usize>().unwrap());
    let want: Vec<String> = (1..200).map(|i| format!("$v{i}")).collect();
    assert_eq!(rights, want);
}

/// A window starts every 64 levels, at each node there: at three depths of
/// this chain, a level, its `.`, its right side, and the `$` and name of the
/// right side above it.
#[test]
fn a_window_starts_every_sixty_four_levels() {
    let source = chain(200);
    let tree = parse(&source);
    let roots = window_roots(tree.root_node(), &(0..usize::MAX));
    let texts: Vec<&str> = roots.iter().map(|n| n.utf8_text(source.as_bytes()).unwrap()).collect();
    assert!(texts[0].ends_with("$v137"), "{texts:?}");
    assert_eq!(texts.len(), 15);
}
