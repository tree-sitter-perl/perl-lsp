//! The methods a `has` makes, by what its options name and what `is` asks
//! for: one read of the slot, whatever name it is called by.

use super::*;

/// The methods of `x` a class has, `name(N)` where the call takes N
/// arguments, in source order.
fn made(framework: &str, options: &str) -> Vec<String> {
    let fa = build_fa(&format!("package Foo;\nuse {framework};\nhas x => ({options});\n"));
    let params = |s: &Symbol| match &s.detail {
        SymbolDetail::Sub { params, .. } => params.len(),
        _ => 0,
    };
    fa.symbols().iter().filter(|s| s.kind == SymKind::Method).map(|s| format!("{}({})", s.name, params(s))).collect()
}

/// What Moo 2.005 and Moose 2.2 make, by `->can`.
#[test]
fn an_option_that_names_an_accessor_takes_the_place_of_the_attributes_name() {
    assert_eq!(made("Moo", "is => 'ro'"), ["x(0)"]);
    assert_eq!(made("Moo", "is => 'ro', reader => 'get_x'"), ["get_x(0)"]);
    assert_eq!(made("Moo", "is => 'ro', writer => 'set_x'"), ["x(0)", "set_x(1)"]);
    assert_eq!(made("Moo", "is => 'rw', reader => 'get_x'"), ["x(0)", "x(1)", "get_x(0)"]);
    assert_eq!(made("Moo", "is => 'rw', reader => 'get_x', writer => 'set_x'"), ["get_x(0)", "set_x(1)"]);
    assert_eq!(made("Moo", "is => 'rw', accessor => 'acc_x'"), ["acc_x(0)", "acc_x(1)"]);
    assert_eq!(made("Moo", "is => 'rwp', writer => 'set_x'"), ["x(0)", "set_x(1)"]);
    assert_eq!(made("Moo", "is => 'bare', reader => 'get_x'"), ["get_x(0)"]);
    // Moo dies here ("Must have an is"); Moose makes the reader, and writes
    // only by the name it is given.
    assert_eq!(made("Moo", "reader => 'get_x'"), [""; 0]);
    assert_eq!(made("Moose", "reader => 'get_x'"), ["get_x(0)"]);
    assert_eq!(made("Moose", "is => 'rw', writer => 'set_x'"), ["x(0)", "set_x(1)"]);
}

/// The slot's declared type, or what it holds with none declared.
#[test]
fn a_named_reader_answers_as_the_attributes_own() {
    let src = "package Cart;\nuse Moo;\npackage Foo;\nuse Moose;\n\
        has size => (reader => 'get_size', isa => 'Str');\n\
        has cart => (is => 'ro', reader => 'get_cart', default => sub { Cart->new });\n\
        has both => (accessor => 'the_cart', default => sub { Cart->new });\n\
        package Bar;\nuse Moo;\n\
        has cart => (is => 'ro', reader => 'get_cart', default => sub { Cart->new });\n\
        has hat => (is => 'ro', default => sub { Cart->new });\n";
    let fa = build_fa(src);
    let says = |class: &str, method: &str| fa.find_method_return_type(class, method, None, Some(0)).map(|t| fa.render_type(&t));
    let said = [("Foo", "get_size"), ("Foo", "get_cart"), ("Foo", "the_cart"), ("Bar", "get_cart"), ("Bar", "hat")].map(|(c, m)| says(c, m).unwrap_or_default());
    assert_eq!(said, ["String", "Cart|…", "Cart|…", "Cart|…", "Cart|…"]);
}

/// Moose's `new` takes the key of an attribute with no accessor at all.
#[test]
fn an_attribute_with_no_is_is_still_a_constructor_key() {
    let keys = |framework: &str| {
        let fa = build_fa(&format!("package Foo;\nuse {framework};\nhas x => (default => 1);\n"));
        fa.symbols().iter().filter(|s| s.kind == SymKind::HashKeyDef).map(|s| s.name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(keys("Moose"), ["x"]);
    assert_eq!(keys("Moo"), [""; 0]);
}

/// `reader => 'x'` writes the attribute's name a second time: the attribute
/// declares the method, and a rename writes both.
#[test]
fn a_reader_of_the_attributes_own_name_is_declared_by_the_attribute() {
    let fa = build_fa("package Foo;\nuse Moose;\nhas x => (\n  reader => 'x');\nsub go { $_[0]->x }\n");
    assert_eq!(fa.find_definition(Point::new(4, 16), None).map(|d| d.start), Some(Point::new(2, 4)));
    let mut edits: Vec<_> = fa.rename_at(Point::new(2, 4), "y").expect("renames").into_iter().map(|(at, text)| (at.start.row, at.start.column, text)).collect();
    edits.sort();
    assert_eq!(edits, [(2, 4, "y".to_string()), (3, 13, "y".to_string()), (4, 16, "y".to_string())]);
}
