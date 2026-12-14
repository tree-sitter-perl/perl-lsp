use super::*;
use crate::build::language_driver::LanguageDriver;

/// Every section Perl's syntax docs map a topic to is in its bundled page,
/// so a perl without pods still answers. A later perl that renames a
/// heading fails here when the copy is refreshed
/// (`scripts/vendor-syntax-pods.pl`), not in a user's hover.
#[test]
fn every_syntax_topic_is_in_its_bundled_page() {
    let docs = crate::build::language_driver::PerlDriver.syntax_docs().expect("perl registers syntax docs");
    let sections = crate::build::syntax_docs::sections(&ts_parser_perl::LANGUAGE.into(), &docs).expect("compiles");
    for (page, heading) in sections {
        let pod = bundled_page(page).unwrap_or_else(|| panic!("{page}.pod is not bundled"));
        let body = crate::build::pod::extract_heading_section(heading, pod)
            .unwrap_or_else(|| panic!("{page}.pod bundles no \"{heading}\""));
        assert!(body.len() > 100, "{page} \"{heading}\": {body}");
    }
}

/// The running perl's page answers first, footed with its perl; a page
/// that does not hold the section, or no runtime page at all, falls back
/// to the bundled copy, footed as bundled.
#[test]
fn a_section_comes_from_the_runtime_page_else_the_bundled_one() {
    let runtime = Some(("=head2 Statement Modifiers\n\nRuntime text.\n".to_string(), "5.40.0 (runtime)".to_string()));
    let md = section_from("perlsyn", "Statement Modifiers", runtime.clone()).expect("runtime");
    assert!(md.starts_with("### Statement Modifiers\n\n") && md.contains("Runtime text."), "{md}");
    assert!(md.ends_with("*from perlsyn.pod (perl 5.40.0 (runtime))*"), "{md}");

    let bundled = format!("*from perlsyn.pod (perl {} (bundled))*", BUNDLED_VERSION.trim());
    let md = section_from("perlsyn", "Compound Statements", runtime).expect("bundled");
    assert!(md.ends_with(&bundled) && !md.contains("Runtime text."), "{md}");
    let md = section_from("perlsyn", "Compound Statements", None).expect("bundled");
    assert!(md.ends_with(&bundled), "{md}");
    assert_eq!(section_from("perlsyn", "No Such Section", None), None);
}
