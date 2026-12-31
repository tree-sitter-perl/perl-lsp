use super::*;

/// A tree read on another thread than the one that parsed it still reads a
/// redundant paren as its value. On wasm, such a thread gets a copy of the
/// tree's grammar that is not equal to the grammar itself, so a check by
/// `Language` equality would call the tree "not Perl" and keep the paren.
#[test]
fn a_tree_read_on_another_thread_still_drops_a_redundant_paren() {
    let mut p = tree_sitter::Parser::new();
    p.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = p.parse("my $o = (A->new);\n", None).unwrap();
    let kind = std::thread::scope(|s| {
        s.spawn(|| {
            let root = tree.root_node();
            let statement = root.named_child(0).unwrap();
            let assign = statement.named_child(0).unwrap();
            assign.field(Field::Right).map(|v| v.kind().to_string())
        })
        .join()
        .unwrap()
    });
    assert_eq!(kind.as_deref(), Some("method_call_expression"));
}
