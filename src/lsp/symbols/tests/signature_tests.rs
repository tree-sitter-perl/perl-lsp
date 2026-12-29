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
    let sig = &help.signatures[help.active_signature.unwrap() as usize];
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
    let mut named: Vec<String> = named.collect();
    // `print(FILEHANDLE LIST)`: no comma after the first.
    let led = sig.label.split_once('(').unwrap().1.split_once(' ').is_some_and(|(first, _)| first.chars().all(char::is_alphabetic));
    if led {
        let first = named.remove(0);
        named[0] = format!("{first} {}", named[0]);
    }
    Some((format!("{}({})", sig.label.split('(').next().unwrap(), named.join(", ")), said))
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
    assert_eq!(lit("greet(time ^);"), "greet([$name])");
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

/// A builtin shows the form of it the call is written in.
#[test]
fn a_builtin_shows_what_it_takes() {
    assert_eq!(lit("substr $x, ^;"), "substr(EXPR, [OFFSET], LENGTH, REPLACEMENT)");
    assert_eq!(lit("substr($x, 1, ^)"), "substr(EXPR, OFFSET, [LENGTH], REPLACEMENT)");
    assert_eq!(lit("splice(^"), "splice([ARRAY], OFFSET, LENGTH, LIST)");
    assert_eq!(lit("push ^;"), "push([ARRAY], LIST)");
    assert_eq!(lit("push @a, 1, 2, ^;"), "push(ARRAY, [LIST])");
    assert_eq!(lit("lc ^;"), "lc([EXPR])");
    assert_eq!(lit("lc($x^);"), "lc([EXPR])");
    assert_eq!(lit("greet(lc($x^));"), "lc([EXPR])");
    assert_eq!(lit("greet(lc($x)^);"), "greet([$name])");
    assert_eq!(lit("pus^h @a, 1;"), "push(ARRAY, LIST)");
    assert_eq!(lit("CORE::push(@a, ^);"), "push(ARRAY, [LIST])");
}

/// A handle or a block is the first argument with no comma after it, and
/// picks the form that starts with one.
#[test]
fn a_builtin_led_by_a_handle_or_a_block_shows_that_form() {
    assert_eq!(lit("print ^;"), "print([LIST])");
    assert_eq!(lit("print STDERR ^;"), "print(FILEHANDLE [LIST])");
    assert_eq!(lit("print {$x} 'a', ^;"), "print(FILEHANDLE [LIST])");
    assert_eq!(lit("printf STDERR '%d', ^;"), "printf(FILEHANDLE FORMAT, [LIST])");
    assert_eq!(lit("printf '%d', ^;"), "printf(FORMAT, [LIST])");
    assert_eq!(lit("close STDERR ^;"), "close([FILEHANDLE])");
    assert_eq!(lit("map { $_ } 1, ^;"), "map(BLOCK [LIST])");
    assert_eq!(lit("map $_, 1, ^;"), "map(EXPR, [LIST])");
    assert_eq!(lit("sort { $a <=> $b } 1, ^;"), "sort(BLOCK [LIST])");
    assert_eq!(lit("sort by_name 1, ^;"), "sort(SUBNAME [LIST])");
    assert_eq!(lit("greet(map { ^ } 1);"), "greet([$name])");
}

/// The form with room for the argument is the one shown; where none has,
/// that is said.
#[test]
fn a_builtin_shows_the_form_with_room_for_the_argument() {
    assert_eq!(lit("select(^);"), "select([FILEHANDLE])");
    assert_eq!(lit("select($x, ^);"), "select(RBITS, [WBITS], EBITS, TIMEOUT)");
    assert_eq!(
        shown("atan2(1, 2, 3^);").unwrap(),
        (
            "atan2(Y, X)".into(),
            Some("This is argument 3, and `atan2` takes only 2.\n\narctangent of Y/X in the range -PI to PI".into()),
        ),
    );
}

/// A block handed to a sub is its first argument (`&` is `$_[0]`).
#[test]
fn a_block_is_the_first_argument_of_the_sub_it_is_handed_to() {
    assert_eq!(lit("shop_total { 1 } ^ 2;"), "shop_total($price, [$count])");
}
