use super::*;

#[test]
fn test_document_new() {
    let doc = Document::new("my $x = 1;".to_string(), None).unwrap();
    assert_eq!(doc.text, "my $x = 1;");
    assert_eq!(doc.tree.root_node().kind(), "source_file");
}

#[test]
fn test_document_update() {
    let mut doc = Document::new("my $x = 1;".to_string(), None).unwrap();
    doc.update("my $y = 2;".to_string());
    assert_eq!(doc.text, "my $y = 2;");
    assert_eq!(doc.tree.root_node().kind(), "source_file");
}

#[test]
fn test_byte_to_point() {
    assert_eq!(byte_to_point(b"hello\nworld", 0), Point::new(0, 0));
    assert_eq!(byte_to_point(b"hello\nworld", 5), Point::new(0, 5));
    assert_eq!(byte_to_point(b"hello\nworld", 6), Point::new(1, 0));
    assert_eq!(byte_to_point(b"hello\nworld", 8), Point::new(1, 2));
}

#[test]
fn test_incremental_update_preserves_tree() {
    // Simulate typing `$self->` mid-line in a sub body
    let original = "sub add {\n    my ($self, $a, $b) = @_;\n    my $result = $a + $b;\n    return $result;\n}\n";
    let mut doc = Document::new(original.to_string(), None).unwrap();

    // Insert `$self->` at beginning of line 3 (after "    ")
    let edited = "sub add {\n    my ($self, $a, $b) = @_;\n    $self->my $result = $a + $b;\n    return $result;\n}\n";
    doc.update(edited.to_string());

    // The tree should still have a root source_file, not be completely borked
    assert_eq!(doc.tree.root_node().kind(), "source_file");

    // The sub declaration should still be recognized
    let root = doc.tree.root_node();
    let mut found_sub = false;
    for i in 0..root.named_child_count() {
        if let Some(child) = root.named_child(i) {
            if child.kind() == "subroutine_declaration_statement" {
                found_sub = true;
                break;
            }
        }
    }
    assert!(found_sub, "sub declaration should survive partial edit");
}

fn tree_rows(tree: &Tree) -> Vec<(u16, usize, usize, Point, Point)> {
    let mut rows = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let n = cursor.node();
        rows.push((n.kind_id(), n.start_byte(), n.end_byte(), n.start_position(), n.end_position()));
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return rows;
            }
        }
    }
}

const TYPED_ATTRS: &str = "package Shop;\nuse Moo;\nuse Types::Standard qw(ArrayRef Str InstanceOf);\n\nhas items => (is => 'ro', isa => ArrayRef[Str], default => sub { [] });\nhas cart => (is => 'ro', isa => InstanceOf['Shop::Cart'], handles => ['total']);\n\nsub count { my ($self) = @_; scalar @{ $self->items } }\n1;\n";

/// The open document holds the tree the analysis was built from: a
/// constraint's parameter is its one argument, and the options after it are
/// the attribute's.
#[test]
fn the_document_tree_is_the_tree_perl_reads() {
    let doc = Document::new(TYPED_ATTRS.to_string(), None).unwrap();
    // Parenless calls: the two `has` in the held tree, and the two
    // constraints as well in the tree as written.
    let parenless = |t: &Tree| t.root_node().to_sexp().matches("ambiguous_function_call_expression").count();
    assert_eq!(parenless(&doc.tree), 2);
    let mut parser = builder::create_parser();
    let first = parser.parse(TYPED_ATTRS, None).unwrap();
    assert_eq!(parenless(&first), 4);
    assert_eq!(
        doc.analysis.canonical_value(),
        builder::build(&first, TYPED_ATTRS.as_bytes()).canonical_value(),
    );
}

/// An edit applied to the held tree lands where a fresh parse of the new text
/// does — tree and analysis — whether it types inside a constraint, adds or
/// removes one, takes the library's `use` away, or leaves a bracket open.
#[test]
fn an_edited_document_reads_like_a_fresh_one() {
    let steps: &[(&str, &str)] = &[
        ("ArrayRef[Str]", "ArrayRef[Str|InstanceOf['X']]"),
        ("sub count", "has name => (is => 'rw', isa => Str, required => 1);\n\nsub count"),
        ("scalar @{ $self->items }", "scalar(@{ $self->items }) + 1"),
        ("use Types::Standard qw(ArrayRef Str InstanceOf);\n", ""),
        ("use Moo;\n", "use Moo;\nuse Types::Standard qw(ArrayRef Str InstanceOf);\n"),
        ("InstanceOf['Shop::Cart']", "InstanceOf['Shop::Cart'"),
        ("InstanceOf['Shop::Cart'", "InstanceOf['Shop::Cart']"),
        ("isa => Str, required => 1", "isa => Str"),
        ("has cart", "sub one($) { $_[0] }\nmy @pair = (one 1, 2);\nhas cart"),
        ("sub one($)", "sub one($$)"),
    ];
    let mut text = TYPED_ATTRS.to_string();
    let mut doc = Document::new(text.clone(), None).unwrap();
    for (from, to) in steps {
        assert!(text.contains(from), "step `{from}` does not apply");
        text = text.replacen(from, to, 1);
        doc.update(text.clone());
        let fresh = Document::new(text.clone(), None).unwrap();
        assert_eq!(tree_rows(&doc.tree), tree_rows(&fresh.tree), "tree after `{from}` -> `{to}`");
        assert_eq!(
            doc.analysis.canonical_value(),
            fresh.analysis.canonical_value(),
            "analysis after `{from}` -> `{to}`",
        );
    }
}
