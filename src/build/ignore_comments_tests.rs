use super::*;
use crate::build::packs::{cmake_pack, cpp_pack, perl_pack, php_pack, python_pack, r_pack};
use crate::build::query_extract::LangPack;

fn read(pack: LangPack, language: Language, src: &str) -> Vec<IgnoreComment> {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&language).unwrap();
    let tree = parser.parse(src, None).unwrap();
    ignore_comments(tree.root_node(), src.as_bytes(), pack.comments_source)
}

/// The text each ignore covers, its pieces joined by ` … `, whitespace
/// squeezed; `FILE` / `TOO LATE` for an `ignore-file`.
fn covered(pack: LangPack, language: Language, src: &str) -> Vec<String> {
    let offset = |p: Point| src.split_inclusive('\n').take(p.row).map(str::len).sum::<usize>() + p.column;
    let text = |s: &Span| src[offset(s.start)..offset(s.end)].split_whitespace().collect::<Vec<_>>().join(" ");
    read(pack, language, src)
        .iter()
        .map(|i| match &i.covers {
            IgnoreCover::Spans(spans) => spans.iter().map(text).collect::<Vec<_>>().join(" … "),
            IgnoreCover::File => "FILE".into(),
            IgnoreCover::FileTooLate => "TOO LATE".into(),
        })
        .collect()
}

fn perl(src: &str) -> Vec<String> {
    covered(perl_pack(), ts_parser_perl::LANGUAGE.into(), src)
}
fn php(src: &str) -> Vec<String> {
    covered(php_pack(), tree_sitter_php::LANGUAGE_PHP.into(), src)
}
fn python(src: &str) -> Vec<String> {
    covered(python_pack(), tree_sitter_python::LANGUAGE.into(), src)
}
fn cpp(src: &str) -> Vec<String> {
    covered(cpp_pack(), tree_sitter_cpp::LANGUAGE.into(), src)
}

#[test]
fn bundled_comment_documents_compile() {
    for (id, pack, language) in [
        ("perl", perl_pack(), Language::from(ts_parser_perl::LANGUAGE)),
        ("php", php_pack(), tree_sitter_php::LANGUAGE_PHP.into()),
        ("python", python_pack(), tree_sitter_python::LANGUAGE.into()),
        ("cpp", cpp_pack(), tree_sitter_cpp::LANGUAGE.into()),
        ("r", r_pack(), tree_sitter_r::LANGUAGE.into()),
        ("cmake", cmake_pack(), tree_sitter_cmake::LANGUAGE.into()),
    ] {
        if let Err(e) = compile(&language, pack.comments_source) {
            panic!("queries/{id}/comments.scm: {e}");
        }
    }
}

// ---- the comment's text ----

fn written(text: &str) -> Vec<(Form, Vec<String>)> {
    directives(text).into_iter().map(|d| (d.form, d.names.into_iter().map(|(n, _)| n).collect())).collect()
}

#[test]
fn an_ignore_names_its_checks_and_the_rest_is_a_reason() {
    assert_eq!(written("# perl-lsp: ignore(a-b, c) kids (all of them) are nodes"), [(Form::Here, vec!["a-b".to_string(), "c".into()])]);
}

#[test]
fn an_ignore_is_found_after_another_tools_comment() {
    assert_eq!(written("## no critic (X) # perl-lsp: ignore(a)"), [(Form::Here, vec!["a".to_string()])]);
}

#[test]
fn an_ignore_without_a_closed_list_names_nothing() {
    assert_eq!(written("# perl-lsp: ignore this line"), [(Form::Here, vec![])]);
    assert_eq!(written("# perl-lsp: ignore(a and so on"), [(Form::Here, vec![])]);
    assert_eq!(written("# perl-lsp: ignore-file()"), [(Form::File, vec![])]);
}

#[test]
fn other_words_after_the_marker_are_prose() {
    assert_eq!(written("# perl-lsp: ignores nothing, see the docs"), []);
}

#[test]
fn a_name_sits_where_it_is_written() {
    let src = "/* one\n   perl-lsp: ignore(a, bc) */\nf();\n";
    let found = read(cpp_pack(), tree_sitter_cpp::LANGUAGE.into(), src);
    let at = |s: Span| (s.start.row, s.start.column, s.end.column);
    assert_eq!(at(found[0].span), (1, 3, 26));
    assert_eq!(at(found[0].names[1].span), (1, 23, 25));
}

// ---- what it covers ----

#[test]
fn an_own_line_ignore_covers_the_next_statement_whole() {
    let src = "# perl-lsp: ignore(x)\n# another tool's note\nfoo($a,\n    $b);\nbar();\n";
    assert_eq!(perl(src), ["foo($a, $b)"]);
}

#[test]
fn a_trailing_ignore_covers_the_statement_it_follows() {
    let src = "foo();\n$x->go(\n    $a, $b\n);    # perl-lsp: ignore(x)\nbar();\n";
    assert_eq!(perl(src), ["$x->go( $a, $b )"]);
}

#[test]
fn an_ignore_beside_one_item_covers_that_item() {
    let src = "my %h = (\n    # perl-lsp: ignore(x)\n    a => $x->a,\n    b => $x->b,\n    c => $x->c, # perl-lsp: ignore(x)\n    d => $x->d # perl-lsp: ignore(x)\n);\n";
    assert_eq!(perl(src), ["a => $x->a", "c => $x->c", "d => $x->d"]);
}

#[test]
fn an_ignore_on_a_body_covers_the_opening_part() {
    let src = "# perl-lsp: ignore(x)\nif ($x->a) {\n    $x->b;\n}\nelsif ($x->c) {\n    $x->d;\n}\n";
    assert_eq!(perl(src), ["if ($x->a) … elsif ($x->c)"]);
    assert_eq!(perl("foreach my $k ($x->all) { # perl-lsp: ignore(x)\n    $k->go;\n}\n"), ["foreach my $k ($x->all)"]);
    assert_eq!(perl("$x->each(sub { # perl-lsp: ignore(x)\n    $_->go;\n});\n"), ["$x->each(sub … )"]);
}

#[test]
fn a_one_line_body_is_part_of_its_statement() {
    assert_eq!(perl("sub f { $_[0]->go } # perl-lsp: ignore(x)\n"), ["sub f { $_[0]->go }"]);
    assert_eq!(perl("# perl-lsp: ignore(x)\npush @{\n    $x->list\n}, 1;\n"), ["push @{ $x->list }, 1"]);
}

#[test]
fn an_ignore_inside_a_chain_covers_what_follows_or_the_statement() {
    let src = "$x\n    # perl-lsp: ignore(x)\n    ->a\n    ->b;\n$y\n    ->a # perl-lsp: ignore(x)\n    ->b;\n";
    assert_eq!(perl(src), ["->a", "$y ->a # perl-lsp: ignore(x) ->b"]);
}

#[test]
fn an_ignore_with_nothing_after_it_covers_nothing() {
    assert_eq!(perl("sub f {\n    g();\n    # perl-lsp: ignore(x)\n}\nh();\n"), [""]);
}

#[test]
fn ignore_file_covers_the_file_from_above_its_first_statement() {
    assert_eq!(perl("#!/usr/bin/perl\n# perl-lsp: ignore-file(x)\nuse strict;\n"), ["FILE"]);
    assert_eq!(perl("use strict;\n# perl-lsp: ignore-file(x)\n"), ["TOO LATE"]);
    assert_eq!(php("<?php\n// perl-lsp: ignore-file(x)\nf();\n"), ["FILE"]);
}

#[test]
fn php_statements_items_and_bodies() {
    let src = "<?php\nclass A {\n    // perl-lsp: ignore(x)\n    public function f(B $b) {\n        $b->id = 1; // perl-lsp: ignore(x)\n        return [\n            'a' => $b->a, // perl-lsp: ignore(x)\n            'b' => $b->b,\n        ];\n    }\n}\n";
    assert_eq!(php(src), ["public function f(B $b)", "$b->id = 1;", "'a' => $b->a"]);
}

#[test]
fn php_statements_under_a_case() {
    let src = "<?php\nswitch ($x->a) { // perl-lsp: ignore(x)\n    case 1:\n        $x->b(); // perl-lsp: ignore(x)\n        // perl-lsp: ignore(x)\n        $x->c();\n}\n";
    assert_eq!(php(src), ["switch ($x->a)", "$x->b();", "$x->c();"]);
}

#[test]
fn python_statements_items_and_bodies() {
    let src = "def f(a):  # perl-lsp: ignore(x)\n    # perl-lsp: ignore(x)\n    g(a,  # perl-lsp: ignore(x)\n      a.b)\n    return a.c  # perl-lsp: ignore(x)\n";
    assert_eq!(python(src), ["def f(a): # perl-lsp: ignore(x) # perl-lsp: ignore(x)", "g(a, # perl-lsp: ignore(x) a.b)", "a", "return a.c"]);
}

#[test]
fn a_python_ignore_after_a_block_covers_what_it_lines_up_with() {
    assert_eq!(python("def f(a):\n    return a\n# perl-lsp: ignore(x)\ng()\n"), ["g()"]);
}

#[test]
fn cpp_statements_items_and_bodies() {
    let src = "int f(A* a, // perl-lsp: ignore(x)\n      B b) {\n  // perl-lsp: ignore(x)\n  if (a.x)\n    a.y();\n  switch (b.k) {\n    case 1:\n      a.z(); // perl-lsp: ignore(x)\n      break;\n  }\n}\n";
    assert_eq!(cpp(src), ["A* a", "if (a.x)", "a.z();"]);
}
