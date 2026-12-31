//! Where a new `use` line goes in a php file, and how it is written.

use super::*;

const DOCUMENT: &str = include_str!("../../queries/php/imports.scm");

fn php() -> Language {
    tree_sitter_php::LANGUAGE_PHP.into()
}

#[test]
fn the_bundled_document_compiles() {
    if let Err(e) = compile(&php(), DOCUMENT) {
        panic!("queries/php/imports.scm: {e}");
    }
}

/// `src` once `Shop\Dog` is imported into `table` for the code at its `|`.
fn imported(table: NameTable, src: &str) -> String {
    let cursor = src.find('|').expect("a cursor");
    let src = src.replacen('|', "", 1);
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&php()).unwrap();
    let tree = parser.parse(&src, None).unwrap();
    let site = import_site(tree.root_node(), &src, DOCUMENT, cursor).expect("a place");
    let row: usize = src.split_inclusive('\n').take(site.at.row).map(str::len).sum();
    let at = row + site.at.column;
    format!("{}{}{}", &src[..at], site.import(table, "Shop\\Dog"), &src[at..])
}

#[test]
fn an_import_goes_under_the_ones_there() {
    assert_eq!(
        imported(NameTable::Class, "<?php\nnamespace App;\n\nuse A\\B;\nuse C\\D; // kept\n\nnew Dog|;\n"),
        "<?php\nnamespace App;\n\nuse A\\B;\nuse C\\D; // kept\nuse Shop\\Dog;\n\nnew Dog;\n"
    );
}

#[test]
fn the_first_import_goes_under_what_opens_the_file() {
    assert_eq!(
        imported(NameTable::Function, "<?php\ndeclare(strict_types=1);\n\ndog|();\n"),
        "<?php\ndeclare(strict_types=1);\n\nuse function Shop\\Dog;\n\ndog();\n"
    );
    assert_eq!(imported(NameTable::Class, "<?php\nnew Dog|;\n"), "<?php\n\nuse Shop\\Dog;\n\nnew Dog;\n");
}

#[test]
fn an_import_goes_in_the_namespace_its_reader_is_in() {
    assert_eq!(
        imported(NameTable::Constant, "<?php\nnamespace A {\n    use X\\Y;\n}\nnamespace B {\n    echo DOG|;\n}\n"),
        "<?php\nnamespace A {\n    use X\\Y;\n}\nnamespace B {\n\nuse const Shop\\Dog;\n\n    echo DOG;\n}\n"
    );
}
