use super::*;

fn perl() -> Language {
    ts_parser_perl::LANGUAGE.into()
}

fn compile(query: &str, topics: &str) -> Result<SyntaxDocs, String> {
    SyntaxDocs::compile(&perl(), query, topics, |_, _| None)
}

/// The query and its topics are one contract: a capture outside the
/// `@doc.<topic>` vocabulary, a topic with no row, a row no capture
/// names, and an unknown predicate each fail the compile instead of
/// matching nothing in silence.
#[test]
fn a_document_and_its_topics_cannot_drift_apart() {
    let row = r#"{"compound": ["perlsyn", "Compound Statements"]}"#;
    let err = |q: &str, t: &str| compile(q, t).err().unwrap_or_default();
    assert!(err(r#"(conditional_statement "if" @kw)"#, row).contains("is not a @doc.<topic>"));
    assert!(err(r#"(conditional_statement "if" @doc.compund)"#, row).contains("names no topic"));
    assert!(
        err(r#"(conditional_statement "if" @doc.compound)"#, r#"{"compound": ["a", "b"], "loop": ["a", "c"]}"#)
            .contains("`loop` is captured nowhere")
    );
    assert!(err(r#"((conditional_statement "if" @doc.compound) (#bogus? @doc.compound))"#, row).contains("unknown predicate"));
    assert!(compile(r#"(conditional_statement "if" @doc.compound)"#, row).is_ok());
}

/// Perl's registered documents compile, and every topic they map lands on
/// a page and a heading.
#[test]
fn perls_syntax_docs_compile() {
    let docs = crate::build::language_driver::perl_syntax_docs().as_ref().expect("perl's syntax docs compile");
    let sections = docs.sections();
    assert_eq!(sections.len(), 12, "{sections:?}");
}
