//! Which call the cursor is in and which parameter its argument fills.

use super::*;

const SUBS: &str = "use v5.36;
sub shop_total { my ($price, $count) = @_; return $price * $count }
sub greet ($name) { return $name }
sub label_for ($id, :$size, :$colour) { return $id }
sub ready { return $_[0] }
sub limit () { return 3 }
package Cart { sub add { my ($self, $item) = @_; return $item } }
my ($x, $c);
";

/// The signature shown at `^` with the lit parameter in brackets, then what
/// is said beside it.
fn shown(line: &str) -> Option<(String, Option<String>)> {
    let text = format!("{SUBS}{line}\nmy $after = 2;\n");
    let at = text.find('^').expect("a cursor");
    let text = text.replacen('^', "", 1);
    let before = &text[..at];
    let pos = Position {
        line: before.matches('\n').count() as u32,
        character: (at - before.rfind('\n').map_or(0, |i| i + 1)) as u32,
    };
    let doc = crate::index::document::Document::new(text.clone(), None).unwrap();
    let help = signature_help_for_test(&doc.analysis, &doc.tree, &text, pos, &ModuleIndex::new_for_test())?;
    let sig = &help.signatures[0];
    let params = sig.parameters.as_ref().unwrap();
    let named = params.iter().enumerate().map(|(i, p)| {
        let ParameterLabel::Simple(label) = &p.label else { panic!("a plain label") };
        let name = label.split(':').find(|s| !s.is_empty()).unwrap();
        if Some(i as u32) == sig.active_parameter { format!("[{name}]") } else { name.to_string() }
    });
    let said = sig.documentation.as_ref().map(|d| match d {
        Documentation::String(s) => s.clone(),
        Documentation::MarkupContent(m) => m.value.clone(),
    });
    Some((format!("{}({})", sig.label.split('(').next().unwrap(), named.collect::<Vec<_>>().join(", ")), said))
}

fn lit(line: &str) -> String {
    shown(line).map_or("nothing".to_string(), |(sig, _)| sig)
}

/// The space after a call written without parentheses is still its
/// arguments, whatever comes after the cursor: nothing says it is over.
#[test]
fn a_call_without_parentheses_goes_on_after_a_space() {
    assert_eq!(lit("shop_total 1, ^"), "shop_total($price, [$count])");
    assert_eq!(lit("shop_total 1, ^;"), "shop_total($price, [$count])");
    assert_eq!(lit("sub z { shop_total 1, ^ }"), "shop_total($price, [$count])");
    assert_eq!(lit("shop_total 1 ^;"), "shop_total([$price], $count)");
    assert_eq!(lit("shop_total 1, # the price\n  ^;"), "shop_total($price, [$count])");
    assert_eq!(lit("shop_total ^;"), "shop_total([$price], $count)");
    assert_eq!(lit("greet(shop_total 1, ^);"), "shop_total($price, [$count])");
    assert_eq!(lit("greet(shop_total ^);"), "shop_total([$price], $count)");
}

/// Past its `;`, its `)` or its line, the call is over.
#[test]
fn a_call_without_parentheses_ends_with_its_statement() {
    assert_eq!(lit("shop_total 1, 2; ^"), "nothing");
    assert_eq!(lit("shop_total 1\n^;"), "nothing");
    assert_eq!(lit("shop_total(1, 2) ^;"), "nothing");
}

/// A word that takes nothing (a constant) or that no sub is known for is a
/// value: the cursor stays with the call around it.
#[test]
fn a_word_that_takes_nothing_leaves_the_cursor_to_the_call_around_it() {
    assert_eq!(lit("greet(limit ^);"), "greet([$name])");
    assert_eq!(lit("greet(Cart ^);"), "greet([$name])");
    assert_eq!(lit("limit ^;"), "nothing");
}

/// A method called as a function is passed its receiver like any other
/// argument, so it is one of the parameters shown.
#[test]
fn a_method_called_as_a_function_shows_its_receiver() {
    assert_eq!(lit("Cart::add $c, ^;"), "Cart::add($self, [$item])");
    assert_eq!(lit("Cart::add(^);"), "Cart::add([$self], $item)");
    assert_eq!(lit("Cart->add(^);"), "add([$item])");
}

/// A named argument lights the parameter it names, at its key and at its
/// value, wherever it is written.
#[test]
fn a_named_argument_lights_the_parameter_it_names() {
    assert_eq!(lit("label_for(1, colour => ^);"), "label_for($id, $size, [$colour])");
    assert_eq!(lit("label_for(1, colour => 'red', size => 2^);"), "label_for($id, [$size], $colour)");
    assert_eq!(lit("label_for(1, col^our => 'red');"), "label_for($id, $size, [$colour])");
    assert_eq!(lit("label_for(1, size => 2, ^);"), "label_for($id, $size, [$colour])");
}

/// An argument no parameter names lights none and says so. A sub that names
/// no parameter reads its arguments itself, so nothing is known.
#[test]
fn one_argument_too_many_is_said() {
    let said = |line| shown(line).unwrap();
    assert_eq!(
        said("shop_total(1, 2, 3^);"),
        ("shop_total($price, $count)".into(), Some("This is argument 3, and `shop_total` names only 2.".into())),
    );
    assert_eq!(said("shop_total(1, 2^);"), ("shop_total($price, [$count])".into(), None));
    assert_eq!(said("ready(1, 2^);"), ("ready()".into(), None));
}
