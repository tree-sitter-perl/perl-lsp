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
        if let Some(child) = root.named_child(i as u32) {
            if child.kind() == "subroutine_declaration_statement" {
                found_sub = true;
                break;
            }
        }
    }
    assert!(found_sub, "sub declaration should survive partial edit");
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
    // The options after a constraint are the attribute's: `isa` types the
    // accessor, and `handles` gives the class a `total`.
    let ty = |n: &str| doc.analysis.sub_return_type_at_arity_ctx(n, crate::model::witnesses::ArgCount::Exactly(0), None).map(crate::model::file_analysis::format_type_shape);
    assert_eq!((ty("items").as_deref(), ty("cart").as_deref()), (Some("Sequence<String…>"), Some("Shop::Cart")));
    assert!(doc.analysis.symbols().iter().any(|s| s.name == "total"), "`handles` delegates `total`");
}

/// Each edit applied to the held tree leaves the tree Perl reads and the
/// types it gives: typing inside a constraint, adding or removing one,
/// taking the library's `use` away (the constraints turn plain calls and
/// type nothing), leaving a bracket open, and a prototype that decides how
/// many arguments a parenless call takes.
#[test]
fn an_edited_document_reads_what_perl_reads_after_each_edit() {
    use crate::model::file_analysis::format_type_shape;
    // (from, to, parenless calls in the held tree, the tree has an error,
    // `items`, `cart` and `name`'s types, `@pair` before `has cart`)
    let steps: &[(&str, &str, usize, bool, [&str; 4])] = &[
        // A gap today: a union of constraints is not read, so `items` is a
        // bare ArrayRef (it is `Sequence<String…>` before the edit).
        ("ArrayRef[Str]", "ArrayRef[Str|InstanceOf['X']]", 3, false, ["ArrayRef", "Shop::Cart", "-", "-"]),
        ("sub count", "has name => (is => 'rw', isa => Str, required => 1);\n\nsub count", 4, false, ["ArrayRef", "Shop::Cart", "String", "-"]),
        ("scalar @{ $self->items }", "scalar(@{ $self->items }) + 1", 4, false, ["ArrayRef", "Shop::Cart", "String", "-"]),
        ("use Types::Standard qw(ArrayRef Str InstanceOf);\n", "", 6, false, ["-", "-", "String", "-"]),
        ("use Moo;\n", "use Moo;\nuse Types::Standard qw(ArrayRef Str InstanceOf);\n", 4, false, ["ArrayRef", "Shop::Cart", "String", "-"]),
        ("InstanceOf['Shop::Cart']", "InstanceOf['Shop::Cart'", 5, true, ["ArrayRef", "Shop::Cart", "String", "-"]),
        ("InstanceOf['Shop::Cart'", "InstanceOf['Shop::Cart']", 4, false, ["ArrayRef", "Shop::Cart", "String", "-"]),
        ("isa => Str, required => 1", "isa => Str", 4, false, ["ArrayRef", "Shop::Cart", "String", "-"]),
        // `one` takes one argument: `(one(1), 2)`.
        ("has cart", "sub one($) { $_[0] }\nmy @pair = (one 1, 2);\nhas cart", 4, false, ["ArrayRef", "Shop::Cart", "String", "Sequence<Numeric, Numeric>"]),
        // Now two: `(one(1, 2))`, a call the held tree leaves parenless.
        ("sub one($)", "sub one($$)", 5, false, ["ArrayRef", "Shop::Cart", "String", "Sequence<Numeric>"]),
    ];
    let parenless = |t: &Tree| t.root_node().to_sexp().matches("ambiguous_function_call_expression").count();
    let mut text = TYPED_ATTRS.to_string();
    let mut doc = Document::new(text.clone(), None).unwrap();
    for (from, to, calls, error, [items, cart, name, pair]) in steps {
        assert!(text.contains(from), "step `{from}` does not apply");
        text = text.replacen(from, to, 1);
        doc.update(text.clone());
        let ty = |n: &str| doc.analysis.sub_return_type_at_arity_ctx(n, crate::model::witnesses::ArgCount::Exactly(0), None).map(format_type_shape).unwrap_or("-".into());
        let row = text.lines().position(|l| l.starts_with("has cart")).expect("has cart");
        let held = doc.analysis.inferred_type_via_bag(&"@pair".to_string(), Point::new(row, 0)).map(format_type_shape).unwrap_or("-".into());
        let got = (parenless(&doc.tree), doc.tree.root_node().has_error(), [ty("items"), ty("cart"), ty("name"), held]);
        assert_eq!(got, (*calls, *error, [items, cart, name, pair].map(|s| s.to_string())), "after `{from}` -> `{to}`");
    }
}

