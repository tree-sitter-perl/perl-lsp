//! Inlay hints on the wire: a label whose pieces name declarations goes out
//! as parts with locations, any other as its text.

use super::*;

#[test]
fn inlay_label_parts_carry_their_declarations() {
    let mut lib = parse_analysis(
        "package Foo;\nuse Exporter 'import';\nour @EXPORT_OK = qw(mk hire);\n\
         sub mk { my $n = { head => 1 }; $n->{tail} = $n; return [$n, $n] }\n\
         sub hire { return Shop::Item->new }\n\
         package Shop::Item;\nsub new { bless {}, shift }\n1;\n",
    );
    lib.set_origin(Some(std::path::Path::new("/w/lib/Foo.pm")));
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(std::path::PathBuf::from("/w/lib/Foo.pm"), std::sync::Arc::new(lib));
    // `use Shop::Item` names the class on a line of its own: a use is no
    // definition, so the link still goes to the package.
    let mut app = parse_analysis("use Foo qw(mk hire);\nmy $y = mk();\nmy $w = hire();\nmy $n = 1 + 2;\nuse Shop::Item;\n");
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
    // The back-reference: `my $n` in mk, in the file mk closed in.
    assert_eq!(linked(1, "$n"), Location { uri: foo.clone(), range: Range::new(Position::new(3, 12), Position::new(3, 14)) });
    // The class: its package statement.
    assert_eq!(linked(2, "Shop::Item"), Location { uri: foo, range: Range::new(Position::new(5, 8), Position::new(5, 18)) });
    // The text is unchanged, and a label naming nothing stays a string.
    let InlayHintLabel::LabelParts(parts) = label(1) else { unreachable!() };
    assert_eq!(parts.iter().map(|p| p.value.as_str()).collect::<String>(), ": Sequence<{ head, tail, … }, $n>");
    assert!(hints.iter().all(|h| h.position.line != 3 || matches!(h.label, InlayHintLabel::String(_))));
}
