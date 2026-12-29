//! What plugin code gives the call that asks.

use super::plugin_code::{reads_as_sub_body, CodeTexts};
use crate::model::file_analysis::InferredType;

/// What the file alone reads `text` to return, called on nothing.
fn states(text: &str) -> Option<InferredType> {
    let mut texts = CodeTexts::default();
    texts.value(&text.into(), None);
    let code = texts.analysed();
    let (fa, sub) = code.sub(0).expect("a sub");
    fa.symbol_return_type_stated(sub, None)
}

#[test]
fn a_text_is_the_whole_body_of_a_sub() {
    for whole in ["Foo->new", "my %h; \\%h", "Foo->new # the app", "if (@_ > 1) { return $_[0] } Foo->new"] {
        assert!(reads_as_sub_body(whole), "{whole}");
    }
    for broken in ["", "  ", "Foo->new(", "[Foo->new", "Foo->new)", "'Foo", "1 } sub x { 2"] {
        assert!(!reads_as_sub_body(broken), "{broken}");
    }
}

#[test]
fn a_text_answers_what_its_last_statement_does() {
    assert_eq!(states("Foo->new"), Some(InferredType::ClassName("Foo".into())));
    assert_eq!(states("my $x = Foo->new; $x"), Some(InferredType::ClassName("Foo".into())));
    assert_eq!(states("'red'"), Some(InferredType::text("red")));
    assert_eq!(states("\"$_[0]\""), Some(InferredType::String), "some string, whatever it was given");
}

#[test]
fn one_text_is_one_sub() {
    let mut texts = CodeTexts::default();
    texts.value(&"Foo->new".into(), None);
    texts.value(&"Bar->new".into(), None);
    texts.value(&"Foo->new".into(), None);
    let code = texts.analysed();
    assert!(code.sub(1).is_some());
    assert!(code.sub(2).is_none());
}

/// `__PACKAGE__` and `SUPER::` in a text are the package's it is said of.
#[test]
fn a_text_said_of_another_package_is_a_sub_of_its_own() {
    let mut texts = CodeTexts::default();
    texts.value(&"Foo->new".into(), None);
    texts.value(&"Foo->new".into(), Some("Baz"));
    texts.value(&"Foo->new".into(), Some("Baz"));
    let code = texts.analysed();
    assert!(code.sub(1).is_some());
    assert!(code.sub(2).is_none());
}
