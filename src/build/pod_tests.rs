use super::*;

#[test]
fn test_basic_headings() {
    let pod = "=head1 NAME\n\nFoo - a foo module\n\n=head2 bar\n\nDoes bar things.\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("### NAME"), "got: {}", md);
    assert!(md.contains("#### bar"), "got: {}", md);
    assert!(md.contains("Does bar things."), "got: {}", md);
}

#[test]
fn test_inline_formatting() {
    let pod = "=head2 test\n\nUse C<foo> for B<bold> and I<italic>\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("`foo`"), "got: {}", md);
    assert!(md.contains("**bold**"), "got: {}", md);
    assert!(md.contains("*italic*"), "got: {}", md);
}

#[test]
fn test_double_bracket() {
    let pod = "=head2 test\n\nC<< $hash->{key} >>\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("`$hash->{key}`"), "got: {}", md);
}

#[test]
fn test_link() {
    let pod = "=head2 test\n\nSee L<Foo::Bar>\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(
        md.contains("[Foo::Bar](https://metacpan.org/pod/Foo::Bar)"),
        "got: {}",
        md
    );
}

#[test]
fn test_link_with_text() {
    let pod = "=head2 test\n\nSee L<the docs|http://example.com>\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("[the docs](http://example.com)"), "got: {}", md);
}

#[test]
fn test_link_section() {
    let pod = "=head2 test\n\nSee L<Module/method>\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("Module (method)"), "got: {}", md);
}

#[test]
fn test_link_same_doc_section() {
    // L</section> is a same-document link — no module part, so render just
    // the section text (not a stray leading space + empty module).
    let pod = "=head2 test\n\nSee L</search>\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("search"), "got: {}", md);
    assert!(!md.contains(" (search)"), "empty module leaked: {}", md);
}

#[test]
fn test_link_same_doc_section_quoted() {
    let pod = "=head2 test\n\nSee L</\"search\">\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("search"), "got: {}", md);
    assert!(!md.contains('"'), "quotes not stripped: {}", md);
    assert!(!md.contains(" (search)"), "empty module leaked: {}", md);
}

#[test]
fn test_escape() {
    let pod = "=head2 test\n\nE<lt>tag E<gt>\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("<tag >"), "got: {}", md);
}

#[test]
fn test_verbatim_block() {
    let pod =
        "=head2 example\n\nSome text:\n\n    my $x = 1;\n    my $y = 2;\n\nMore text.\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(
        md.contains("```perl\nmy $x = 1;\nmy $y = 2;\n```"),
        "got: {}",
        md
    );
}

#[test]
fn test_item_list() {
    let pod = "=over\n\n=item * first\n\n=item * second\n\n=back\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("- first"), "got: {}", md);
    assert!(md.contains("- second"), "got: {}", md);
}

#[test]
fn test_item_label() {
    let pod = "=over\n\n=item ensure\n\npresent or absent\n\n=back\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("- **ensure**"), "got: {}", md);
}

#[test]
fn test_truncation() {
    let long_pod = format!("=head2 foo\n\n{}\n\n=cut\n", "x".repeat(3000));
    let md = pod_to_markdown(&long_pod);
    assert!(md.len() <= 2000);
}

#[test]
fn test_head2_section_extraction() {
    let pod = "=head1 METHODS\n\n=head2 path($file)\n\nCreate a path.\n\nReturns a path object.\n\n=head2 other\n\nOther stuff.\n\n=cut\n";
    let section = extract_head2_section("path", pod).unwrap();
    assert!(section.contains("Create a path."), "got: {}", section);
    assert!(
        section.contains("Returns a path object."),
        "got: {}",
        section
    );
    assert!(!section.contains("Other stuff."), "got: {}", section);
}

#[test]
fn test_file_formatting() {
    let pod = "=head2 test\n\nSee F</etc/config>\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("`/etc/config`"), "got: {}", md);
}

#[test]
fn test_item_arrow_method() {
    let pod = "=over\n\n=item $mech->get($url)\n\nPerforms a GET request.\n\n=item $mech->post($url)\n\nPerforms a POST.\n\n=back\n";
    let section = extract_item_section("get", pod).unwrap();
    assert!(
        section.contains("Performs a GET request."),
        "got: {}",
        section
    );
    assert!(!section.contains("Performs a POST."), "got: {}", section);
}

#[test]
fn test_item_bare_name() {
    let pod = "=over\n\n=item connect\n\nConnects to server.\n\n=item disconnect\n\nDisconnects.\n\n=back\n";
    let section = extract_item_section("connect", pod).unwrap();
    assert!(section.contains("Connects to server."), "got: {}", section);
}

#[test]
fn test_item_class_method() {
    let pod = "=over\n\n=item DBI->connect($dsn)\n\nCreates a connection.\n\n=back\n";
    let section = extract_item_section("connect", pod).unwrap();
    assert!(
        section.contains("Creates a connection."),
        "got: {}",
        section
    );
}

#[test]
fn test_item_formatted_name() {
    let pod = "=over\n\n=item C<new>\n\nConstructor.\n\n=back\n";
    let section = extract_item_section("new", pod).unwrap();
    assert!(section.contains("Constructor."), "got: {}", section);
}

#[test]
fn test_item_no_match() {
    let pod = "=over\n\n=item $obj->foo()\n\nDoes foo.\n\n=back\n";
    assert!(extract_item_section("bar", pod).is_none());
}

#[test]
fn test_head2_preferred_over_item() {
    let pod =
        "=head2 path\n\nHead2 doc.\n\n=over\n\n=item $obj->path()\n\nItem doc.\n\n=back\n=cut\n";
    let section = extract_head2_section("path", pod).unwrap();
    assert!(section.contains("Head2 doc."), "got: {}", section);
}

// ---- New edge case tests ----

#[test]
fn test_nested_lists() {
    let pod = "=over\n\n=item * Outer\n\n=over\n\n=item * Inner\n\n=back\n\n=back\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("- Outer"), "got: {}", md);
    assert!(md.contains("- Inner"), "got: {}", md);
}

#[test]
fn test_begin_end_data_region() {
    let pod = "=begin html\n\n<table><tr><td>content</td></tr></table>\n\n=end html\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(
        md.contains("```html"),
        "should have fenced block, got: {}",
        md
    );
    assert!(md.contains("<table>"), "got: {}", md);
}

#[test]
fn test_bold_italic_nesting() {
    let pod = "=head2 test\n\nB<I<important note>>\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("***important note***"), "got: {}", md);
}

#[test]
fn test_triple_angle_bracket() {
    let pod = "=head2 test\n\nC<<<  $hash->{key}  >>>\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("`$hash->{key}`"), "got: {}", md);
}

#[test]
fn test_for_shorthand() {
    let pod = "=for html <img src=\"logo.png\">\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(
        md.contains("```html"),
        "should have fenced block, got: {}",
        md
    );
}

#[test]
fn test_deep_nested_formatting() {
    let pod = "=head2 test\n\nB<I<C<foo>>>\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("***`foo`***"), "got: {}", md);
}

#[test]
fn test_x_index_invisible() {
    let pod = "=head2 test\n\nSee X<index>this\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(
        md.contains("See this"),
        "X<> should be invisible, got: {}",
        md
    );
    assert!(!md.contains("index"), "got: {}", md);
}

#[test]
fn test_z_zero_width() {
    let pod = "=head2 test\n\naZ<>b\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("ab"), "Z<> should produce nothing, got: {}", md);
}

#[test]
fn test_ordered_list() {
    let pod = "=over\n\n=item 1. First\n\n=item 2. Second\n\n=back\n\n=cut\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("1. First"), "got: {}", md);
    assert!(md.contains("2. Second"), "got: {}", md);
    assert!(
        !md.contains("- **1."),
        "should not bold-wrap ordered items, got: {}",
        md
    );
}

#[test]
fn test_consecutive_verbatim_merged() {
    let pod =
        "=head2 test\n\n    block one\n    line two\n\n    block two\n    line three\n\n=cut\n";
    let md = pod_to_markdown(pod);
    // Should be one code block, not two
    let fence_count = md.matches("```").count();
    assert_eq!(
        fence_count, 2,
        "should have exactly one code block (2 fences), got: {}",
        md
    );
    assert!(md.contains("block one"), "got: {}", md);
    assert!(md.contains("block two"), "got: {}", md);
}

#[test]
fn test_eof_without_cut() {
    let pod = "=head1 NAME\n\nModule - description\n";
    let md = pod_to_markdown(pod);
    assert!(md.contains("### NAME"), "got: {}", md);
    assert!(md.contains("Module - description"), "got: {}", md);
}

/// Non-ASCII POD longer than the output cap used to panic: the cap fell inside
/// a multibyte char and `&result[..2000]` sliced it in half. The panic was
/// caught per-file, so the module's whole analysis vanished silently.
/// Found on `Test-BDD-Cucumber-Definitions` (Russian POD) in the CPAN corpus.
///
/// Sweeps a byte-shift because whether the cap lands mid-character depends on
/// alignment — a single fixture can straddle the cap cleanly and pass while the
/// bug is fully present.
#[test]
fn test_multibyte_pod_over_cap_does_not_panic() {
    // Cyrillic is 2 bytes/char, so shifting the body by one byte flips the
    // parity of the cap offset; some shift in this range must land mid-char.
    for pad in 0..4 {
        let body = "\u{041f}\u{0440}\u{043e}\u{0432}\u{0435}\u{0440}\u{043a}\u{0430} ".repeat(400);
        let pod = format!("=head1 NAME\n\n{}{}\n\n=cut\n", "x".repeat(pad), body);
        assert!(pod.len() > 2000, "fixture must exceed the cap");

        let md = pod_to_markdown(&pod);
        assert!(
            md.len() <= 2000,
            "pad={}: cap not applied, got {} bytes",
            pad,
            md.len()
        );
        assert!(md.starts_with("### NAME"), "pad={}: got: {}", pad, md);
    }
}

/// A section runs to the next heading of its level or higher, takes its
/// subsections, skips index entries after the title, and is found even
/// past a construct the POD grammar cannot read (`perlop`'s `C<<<EOF>`).
#[test]
fn extract_heading_section_reads_one_section_by_its_title() {
    let pod = "=head1 DESCRIPTION\n\n\
               C<<<EOF> breaks the grammar here.\n\n\
               =head2 Compound Statements\nX<statement, compound> X<block>\n\n\
               Intro text.\n\n\
               =head3 Loops\n\nLoop text.\n\n\
               =head2 Statement Modifiers\n\nModifier text.\n\n\
               =head1 SEE ALSO\n\nElsewhere.\n";
    let compound = extract_heading_section("Compound Statements", pod).expect("found");
    assert!(compound.contains("Intro text.") && compound.contains("Loop text."), "{compound}");
    assert!(!compound.contains("statement, compound") && !compound.contains("Modifier text."), "{compound}");
    let modifiers = extract_heading_section("Statement Modifiers", pod).expect("found");
    assert!(modifiers.contains("Modifier text.") && !modifiers.contains("Elsewhere."), "{modifiers}");
    assert_eq!(extract_heading_section("Loop", pod), None, "a title matches whole");
    assert_eq!(extract_heading_section("Missing", pod), None);
}
