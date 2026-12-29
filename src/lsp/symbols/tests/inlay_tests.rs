//! Inlay hints on the wire: a label whose pieces name declarations goes out
//! as parts with locations, any other as its text.

use super::*;

#[test]
fn inlay_label_parts_carry_their_declarations() {
    let mut lib = parse_analysis(
        "package Foo;\nuse Exporter 'import';\nour @EXPORT_OK = qw(tree hire);\n\
         sub tree { return $ENV{DEEP} ? [ 1, tree() ] : [] }\n\
         sub hire { return Shop::Item->new }\n\
         package Shop::Item;\nsub new { bless {}, shift }\n1;\n",
    );
    lib.set_origin(Some(std::path::Path::new("/w/lib/Foo.pm")));
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(std::path::PathBuf::from("/w/lib/Foo.pm"), std::sync::Arc::new(lib));
    // `use Shop::Item` names the class on a line of its own: a use is no
    // definition, so the link still goes to the package.
    let mut app = parse_analysis("use Foo qw(tree hire);\nmy $y = tree();\nmy $w = hire();\nmy $n = 1 + 2;\nuse Shop::Item;\nmy $z = tree(1);\n");
    app.set_origin(Some(std::path::Path::new("/w/app.pl")));
    let key = crate::index::open_docs::FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve("/w/app.pl"));
    let range = Range { start: Position::new(0, 0), end: Position::new(9, 0) };
    let hints = inlay_hints(&app, &key, range, Some(&idx));
    let label = |line: u32| hints.iter().find(|h| h.position.line == line).map(|h| h.label.clone()).expect("hinted");
    let linked = |line: u32, piece: &str| -> Location {
        let InlayHintLabel::LabelParts(parts) = label(line) else { panic!("line {line}: no parts") };
        parts.into_iter().find(|p| p.value == piece).and_then(|p| p.location).expect("piece links")
    };
    let foo = Url::from_file_path("/w/lib/Foo.pm").unwrap();
    // The back-reference: `tree`'s declaration, in the file it closed in.
    assert_eq!(linked(1, "tree()"), Location { uri: foo.clone(), range: Range::new(Position::new(3, 4), Position::new(3, 8)) });
    // The class: its package statement.
    assert_eq!(linked(2, "Shop::Item"), Location { uri: foo, range: Range::new(Position::new(5, 8), Position::new(5, 18)) });
    // The text is unchanged, and a label naming nothing stays a string.
    let InlayHintLabel::LabelParts(parts) = label(1) else { unreachable!() };
    assert_eq!(parts.iter().map(|p| p.value.as_str()).collect::<String>(), ": Sequence<>|Sequence<Numeric, tree()>");
    assert!(hints.iter().all(|h| h.position.line != 3 || matches!(h.label, InlayHintLabel::String(_))));
    // Called with arguments the body's own call doesn't pass, the recursion
    // closes at that inner call, and is still `tree`'s return.
    assert_eq!(linked(5, "tree()"), Location { uri: Url::from_file_path("/w/lib/Foo.pm").unwrap(), range: Range::new(Position::new(3, 4), Position::new(3, 8)) });
}

/// A key that may be missing is marked on the key, in the hint's keys alone
/// and in a label's `key?: T`; the value read from it has no key to mark.
#[test]
fn a_key_that_may_be_missing_is_marked_on_the_key() {
    let fa = parse_analysis(
        "sub dish {\n    my %d = (w => 1);\n    $d{unit} = 'g' if $ENV{UNIT};\n    return \\%d;\n}\nmy $d = dish();\nmy $u = $d->{unit};\nmy $w = $d->{w};\n",
    );
    let key = crate::index::open_docs::FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve("/w/app.pl"));
    let range = Range { start: Position::new(5, 0), end: Position::new(8, 0) };
    let hints: Vec<String> = inlay_hints(&fa, &key, range, None)
        .into_iter()
        .map(|h| match h.label {
            InlayHintLabel::String(s) => s,
            InlayHintLabel::LabelParts(parts) => parts.into_iter().map(|p| p.value).collect(),
        })
        .collect();
    assert_eq!(hints, [": { unit?, w }", ": Hopefully<'g'>", ": Numeric"]);
    let dish = fa.inferred_type_via_bag("$d", tree_sitter::Point::new(6, 0)).expect("typed");
    assert_eq!(fa.render_type(&dish), "{ unit?: 'g', w: Numeric }");
}
