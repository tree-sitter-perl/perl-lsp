//! Which declaration of a sub's name answers for it: the last to install it,
//! as Perl has it (`SymbolTable::settle_declarations`). Each source's answer
//! was read off `perl` itself.

use super::*;
use crate::index::module_index::ModuleIndex;
use crate::model::file_analysis::{format_type_shape, FileAnalysis, Symbol};
use std::sync::Arc;

/// The line the sub that answers for `x` in `package` is written on.
fn answers_on(fa: &FileAnalysis, package: &str) -> usize {
    let s: &Symbol = fa.symbols().qualified_callables("x", package).next().expect("declared");
    s.selection_span.start.row
}

fn result(fa: &FileAnalysis) -> String {
    fa.find_method_return_type("main", "x", None, None).as_ref().map_or_else(|| "-".into(), format_type_shape)
}

#[test]
fn the_last_declaration_of_a_sub_answers_for_its_name() {
    for (src, line, gives) in [
        ("sub x { 1 }\nsub x { 'a' }\n", 1, "String"),
        ("sub x { 1 }\nsub x { 'a' }\nsub x { [] }\n", 2, "Sequence<>"),
        // Both arms compile, whichever runs.
        ("if ($ENV{A}) {\n sub x { 1 }\n} else {\n sub x { 'a' }\n}\n", 3, "String"),
        ("package main;\nsub x { 1 }\npackage Other;\nsub x { [] }\npackage main;\nsub x { 'a' }\n", 5, "String"),
        // A forward declaration takes nothing over.
        ("sub x { 'a' }\nsub x;\n", 0, "String"),
        // What the file installs as it runs comes after every `sub`.
        ("*x = sub { 'a' };\nsub x { 1 }\n", 0, "String"),
        ("sub x { 1 }\nsub y { 'a' }\n*x = \\&y;\n", 2, "String"),
        ("sub x { 1 }\n*x = sub { [] };\n*x = sub { 'a' };\n", 2, "String"),
        ("sub x { 1 }\nmy $new = sub { 'a' };\n*x = $new;\n", 2, "String"),
        // `BEGIN` runs as it is read, among the `sub`s.
        ("BEGIN { *x = sub { 1 } }\nsub x { 'a' }\n", 1, "String"),
        ("sub x { 1 }\nBEGIN { *x = sub { 'a' } }\n", 1, "String"),
        ("use constant x => 1;\nsub x { 'a' }\n", 1, "String"),
    ] {
        let fa = build_fa(src);
        assert_eq!((answers_on(&fa, "main"), result(&fa).as_str()), (line, gives), "{src}");
    }
}

/// An install that may not run, or runs only in a call, takes nothing over
/// for certain: a call reaches either.
#[test]
fn an_install_that_may_not_have_run_leaves_the_sub_it_would_replace() {
    for src in [
        "sub x { 1 }\n*x = sub { 'a' } if $ENV{A};\n",
        "sub x { 1 }\nif ($ENV{A}) { *x = sub { 'a' } }\n",
        "sub x { 1 }\nfor (@ARGV) { *x = sub { 'a' } }\n",
        "sub x { 1 }\nsub setup { *x = sub { 'a' } }\n",
    ] {
        let fa = build_fa(src);
        assert_eq!(result(&fa), "Numeric|String", "{src}");
        assert_eq!(answers_on(&fa, "main"), 0, "{src}");
    }
}

/// A call names the sub that answers, wherever it is written.
#[test]
fn a_call_above_a_later_declaration_runs_the_later_one() {
    let fa = build_fa("my $before = x();\nsub x { 1 }\nmy $between = x();\nsub x { 'a' }\nmy $after = x();\n");
    for var in ["$before", "$between", "$after"] {
        assert_eq!(fa.inferred_type_via_bag(var, Point::new(5, 0)), Some(InferredType::String), "{var}");
    }
}

/// A call's arguments are read with it wherever its sub is written, also
/// in half-typed text, where nothing else visits them.
#[test]
fn a_call_in_a_calls_arguments_is_the_sub_it_names() {
    let idx = ModuleIndex::new_for_test();
    let lib = build_fa("package Lib;\nuse Exporter 'import';\nour @EXPORT_OK = qw(conf);\nsub conf { return { host => 'h' } }\n1;\n");
    idx.register_workspace_module("/tmp/declarations_nested_call_lib.pm".into(), Arc::new(lib));
    for src in [
        "use Lib qw(conf);\nmy $v = near(conf());\nsub near { my ($x) = @_; return $x }\n",
        "use Lib qw(conf); sub near { my ($x) = @_; return $x }\n        near(conf())->{\n",
    ] {
        let mut fa = build_fa(src);
        fa.enrich_imported_types_with_keys(Some(&idx));
        let call = Span { start: Point::new(1, 8), end: Point::new(1, 20) };
        let t = fa.expr_type_at_span(call, Some(&idx));
        assert_eq!(t.as_ref().map(format_type_shape).as_deref(), Some("{ host: String }"), "{src}");
    }
}

/// One `has` mints a getter and a writer under one name: neither replaces
/// the other.
#[test]
fn an_accessors_getter_and_writer_stand_together() {
    let fa = build_fa("package P;\nuse Mojo::Base -base;\nhas x => 'a';\n");
    let minted: Vec<_> = fa.symbols().callables_in("x", Some("P")).collect();
    assert_eq!(minted.len(), 2);
    assert!(minted.iter().all(|s| !s.flags.stands_behind()));
}

const COLUMN: &str = "__PACKAGE__->add_columns(qw(title x));\n";
const RELATION: &str = "__PACKAGE__->belongs_to(x => 'Artist');\n";

/// DBIx::Class writes each accessor over the one before it, so the last of a
/// column and a relationship of one name is what the row answers.
#[test]
fn a_relationship_and_a_column_of_one_name_answer_as_the_last_written() {
    for (decls, class) in [([COLUMN, RELATION], Some("Artist")), ([RELATION, COLUMN], None)] {
        let fa = build_fa(&format!("package Cd;\nuse base 'DBIx::Class::Core';\n{}1;\n", decls.concat()));
        assert_eq!(answers_on(&fa, "Cd"), 3);
        let t = fa.find_method_return_type("Cd", "x", None, None);
        assert_eq!(t.as_ref().and_then(|t| t.class_name()), class, "{decls:?}: {t:?}");
    }
}

/// The same where only another file says the class is a DBIx::Class one, so
/// its accessors are minted once that file is read.
#[test]
fn accessors_minted_through_another_files_base_answer_as_the_last_written() {
    let idx = ModuleIndex::new_for_test();
    let base = build_fa("package My::Base;\nuse base 'DBIx::Class::Core';\n1;\n");
    idx.register_workspace_module("/tmp/declarations_base.pm".into(), Arc::new(base));
    for (decls, class) in [([COLUMN, RELATION], Some("Artist")), ([RELATION, COLUMN], None)] {
        let mut fa = build_fa(&format!("package Cd;\nuse base 'My::Base';\n{}1;\n", decls.concat()));
        // Twice: what one enrichment settled, the next settles again.
        for _ in 0..2 {
            fa.enrich_imported_types_with_keys(Some(&idx));
            assert_eq!(answers_on(&fa, "Cd"), 3);
            let t = fa.find_method_return_type("Cd", "x", Some(&idx), None);
            assert_eq!(t.as_ref().and_then(|t| t.class_name()), class, "{decls:?}: {t:?}");
        }
    }
}

/// A symbol that joins a settled table takes its name over there and then,
/// and gives it back when it is dropped: here a relationship that is one
/// only while the base's file is known.
#[test]
fn a_name_goes_back_to_the_sub_an_undone_declaration_replaced() {
    let idx = ModuleIndex::new_for_test();
    let base = build_fa("package My::Base;\nuse base 'DBIx::Class::Core';\n1;\n");
    idx.register_workspace_module("/tmp/declarations_undone_base.pm".into(), Arc::new(base));
    let mut fa = build_fa(&format!("package Cd;\nuse base 'My::Base';\nsub x {{ 1 }}\n{RELATION}1;\n"));
    assert_eq!(answers_on(&fa, "Cd"), 2);
    fa.enrich_imported_types_with_keys(Some(&idx));
    assert_eq!(answers_on(&fa, "Cd"), 3);
    fa.enrich_imported_types_with_keys(None);
    assert_eq!(answers_on(&fa, "Cd"), 2);
    let sub = fa.symbols().callables_in("x", Some("Cd")).next().unwrap();
    assert!(!sub.flags.stands_behind());
}

/// `no warnings` says a second definition is meant; a list says so only by
/// naming `redefine`, and `use warnings` takes it back.
#[test]
fn a_redefinition_is_meant_where_its_warning_is_off() {
    for (second, line) in [
        ("sub x { 2 }", Some(0)),
        ("use warnings; sub x { 2 }", Some(0)),
        ("no warnings 'once'; sub x { 2 }", Some(0)),
        ("{ no warnings 'redefine' }\nsub x { 2 }", Some(0)),
        ("no warnings; use warnings; sub x { 2 }", Some(0)),
        ("no warnings; sub x { 2 }", None),
        ("no warnings 'redefine'; sub x { 2 }", None),
        ("no warnings qw(once redefine); sub x { 2 }", None),
        ("{ no warnings 'redefine'; sub x { 2 } }", None),
        // Not a second body of the name in this package.
        ("*x = sub { 2 };", None),
        ("sub x;", None),
        ("package Q; sub x { 2 }", None),
        ("package P; my sub x { 2 }", None),
    ] {
        let fa = build_fa(&format!("package P; sub x {{ 1 }}\n{second}\n"));
        let found = fa.subs_defined_again().first().map(|(sub, _)| sub.selection_span.start.row);
        assert_eq!(found, line, "{second}");
    }
    let accessors = build_fa(&format!("package Cd;\nuse base 'DBIx::Class::Core';\n{COLUMN}{RELATION}"));
    assert!(accessors.subs_defined_again().is_empty());
}

const MADE: &str = "package Foo;\nsub new { my $c = shift; return bless { response => 1 }, $c }\npackage main;\n";

/// What `var` is shown as at the start of the empty line `src` ends on.
fn shown(src: &str, fa: &FileAnalysis, var: &str) -> String {
    fa.inferred_type_via_bag(var, Point::new(src.lines().count(), 0)).as_ref().map_or_else(|| "-".into(), format_type_shape)
}

/// `\&x` taken before `x` is replaced is the sub it held then, so what
/// wraps it calls that one and never itself.
#[test]
fn a_saved_sub_is_the_one_the_name_held_when_it_was_taken() {
    for (src, gives) in [
        ("my $o = \\&Foo::new;\n*Foo::new = sub { my $t = $o->(@_); return $t };\nmy $v = Foo->new;\n", "Foo"),
        ("BEGIN {\n my $o = \\&Foo::new;\n *Foo::new = sub { my $t = $o->(@_); return $t };\n}\nmy $v = Foo->new;\n", "Foo"),
        // Wrapped twice.
        (
            "my $o = \\&Foo::new; *Foo::new = sub { my $t = $o->(@_); return $t };\n\
             my $p = \\&Foo::new; *Foo::new = sub { my $t = $p->(@_); return $t };\nmy $v = Foo->new;\n",
            "Foo",
        ),
        // Its first argument is the object, as when the name is called.
        ("my $o = \\&Foo::new;\n*Foo::new = sub { 1 };\nmy $v = $o->('Foo');\n", "Foo"),
        ("*orig = \\&Foo::new;\n*Foo::new = sub { 1 };\nmy $v = orig('Foo');\n", "Foo"),
        // Taken as the new sub's own argument.
        ("sub same { return $_[0] }\n*Foo::new = same(\\&Foo::new);\nmy $o = \\&Foo::new;\nmy $v = $o->('Foo');\n", "Foo"),
        // Taken after: the new one.
        ("*Foo::new = sub { 1 };\nmy $o = \\&Foo::new;\nmy $v = $o->('Foo');\n", "Numeric"),
        // A sub's body runs once the file has.
        ("sub get { return \\&Foo::new }\n*Foo::new = sub { 1 };\nmy $v = get()->('Foo');\n", "Numeric"),
        // Either may hold the name: nothing is certain.
        ("*Foo::new = sub { 1 } if $ENV{A};\nmy $o = \\&Foo::new;\n*Foo::new = sub { [] };\nmy $v = $o->('Foo');\n", "-"),
    ] {
        let src = format!("{MADE}{src}");
        assert_eq!(shown(&src, &build_fa(&src), "$v"), gives, "{src}");
    }
}

/// A sub taken above the `sub` that declares it is that sub.
#[test]
fn a_sub_taken_before_it_is_declared_is_the_declared_one() {
    let src = "BEGIN { *y1 = \\&x }\nmy $o = \\&x;\nsub x { 1 }\nmy $v = y1();\nmy $w = $o->();\n";
    let fa = build_fa(src);
    assert_eq!((shown(src, &fa, "$v").as_str(), shown(src, &fa, "$w").as_str()), ("Numeric", "Numeric"));
}

/// A call the file makes before it replaces the sub runs the first one, and
/// is where go-to-definition lands.
#[test]
fn a_call_made_before_a_sub_is_replaced_runs_the_first() {
    let src = "sub x { 1 }\nmy $u = x();\nmy $q = main::x();\nmy $o = \\&x;\n*x = sub { 'a' };\nmy $v = x();\nEND { our $e = x(); }\n";
    let fa = build_fa(src);
    assert_eq!(["$u", "$q", "$v"].map(|var| shown(src, &fa, var)), ["Numeric", "Numeric", "String"]);
    let lands = |row, col| fa.find_definition(Point::new(row, col), None).map(|s| s.start.row);
    assert_eq!([lands(1, 8), lands(2, 14), lands(3, 10), lands(5, 8), lands(6, 15)], [Some(0), Some(0), Some(0), Some(4), Some(4)]);
}

/// The sub replaced may be another file's: what was saved is then not this
/// file's to say, and never the sub that replaced it.
#[test]
fn a_saved_sub_of_another_file_is_not_the_one_that_replaced_it() {
    let idx = ModuleIndex::new_for_test();
    let lib = build_fa("package Lib;\nuse Exporter 'import';\nour @EXPORT_OK = qw(conf);\nsub conf { return [] }\n1;\n");
    idx.register_workspace_module("/tmp/declarations_replaced_lib.pm".into(), Arc::new(lib));
    for (src, gives) in [
        ("use Lib;\nmy $o = \\&Lib::conf;\n*Lib::conf = sub { 1 };\nmy $v = $o->();\n", "-"),
        ("use Lib;\nmy $v = Lib::conf();\n*Lib::conf = sub { 1 };\n", "unknown"),
        ("use Lib 'conf';\nmy $v = conf();\n*conf = sub { 1 };\n", "Sequence<>"),
    ] {
        let mut fa = build_fa(src);
        fa.enrich_imported_types_with_keys(Some(&idx));
        let t = fa.variable_type_whole("$v", crate::model::witnesses::ReadPoint::position(Point::new(src.lines().count(), 0)), Some(&idx));
        assert_eq!(t.as_ref().map_or_else(|| "-".into(), format_type_shape), gives, "{src}");
    }
}
