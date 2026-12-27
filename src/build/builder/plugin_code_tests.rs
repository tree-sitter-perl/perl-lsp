//! What plugin code gives the call that asks.

use super::plugin_code::CodeTexts;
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
fn a_text_answers_what_its_last_statement_does() {
    assert_eq!(states("Foo->new"), Some(InferredType::ClassName("Foo".into())));
    assert_eq!(states("my $x = Foo->new; $x"), Some(InferredType::ClassName("Foo".into())));
    assert_eq!(states("''"), Some(InferredType::String));
}

#[test]
fn one_text_is_one_sub() {
    let mut texts = CodeTexts::default();
    texts.value(&"Foo->new".into(), None);
    texts.value(&"Bar->new".into(), None);
    texts.value(&"Foo->new".into(), Some("Baz"));
    let code = texts.analysed();
    assert!(code.sub(1).is_some());
    assert!(code.sub(2).is_none());
}
