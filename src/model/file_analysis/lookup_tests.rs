//! What each index lookup of a file's tables answers, stated directly.

use super::*;
use tree_sitter::Parser;

fn parse(source: &str) -> FileAnalysis {
    let mut parser = Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

fn p(row: usize, column: usize) -> Point {
    Point::new(row, column)
}

fn region(from: (usize, usize), to: (usize, usize), id: u32) -> (Span, SymbolId) {
    (Span { start: p(from.0, from.1), end: p(to.0, to.1) }, SymbolId(id))
}

fn around(n: &Nested<(Span, SymbolId)>, at: Point) -> Vec<u32> {
    n.around(at).map(|(_, id)| id.0).collect()
}

#[test]
fn a_point_is_in_the_regions_that_hold_it_innermost_first() {
    // 0 holds 1 and 2 side by side; 2 holds 3.
    let n = Nested::from(vec![region((0, 0), (9, 0), 0), region((1, 0), (2, 0), 1), region((3, 0), (6, 0), 2), region((4, 0), (5, 0), 3)]);
    assert_eq!(around(&n, p(1, 5)), [1, 0]);
    assert_eq!(around(&n, p(2, 5)), [0], "between the two inner ones");
    assert_eq!(around(&n, p(4, 5)), [3, 2, 0]);
    assert_eq!(around(&n, p(5, 5)), [2, 0]);
    assert_eq!(around(&n, p(7, 0)), [0]);
    assert!(around(&n, p(9, 1)).is_empty());
}

#[test]
fn regions_that_overlap_without_nesting_each_hold_their_own_points() {
    let n = Nested::from(vec![region((0, 0), (5, 0), 0), region((3, 0), (8, 0), 1), region((7, 0), (7, 9), 2)]);
    assert_eq!(around(&n, p(4, 0)), [1, 0]);
    assert_eq!(around(&n, p(6, 0)), [1]);
    assert_eq!(around(&n, p(7, 3)), [2, 1]);
}

#[test]
fn of_two_regions_over_the_same_text_the_last_added_is_the_inner() {
    let n = Nested::from(vec![region((0, 0), (5, 0), 0), region((0, 0), (5, 0), 1)]);
    assert_eq!(around(&n, p(1, 0)), [1, 0]);
}

#[test]
fn regions_added_after_an_answer_are_found() {
    let mut n = Nested::from(vec![region((0, 0), (9, 0), 0)]);
    assert_eq!(around(&n, p(5, 0)), [0]);
    n.push(region((4, 0), (6, 0), 1));
    assert_eq!(around(&n, p(5, 0)), [1, 0], "added in source order");
    n.push(region((2, 0), (7, 0), 2));
    assert_eq!(around(&n, p(5, 0)), [1, 2, 0], "added out of it");
}

#[test]
fn a_region_that_is_moved_or_cut_short_holds_what_it_now_covers() {
    let mut n = Nested::from(vec![region((0, 0), (9, 0), 0), region((2, 0), (9, 0), 1)]);
    assert_eq!(around(&n, p(5, 0)), [1, 0]);
    n.edit(1, |r| r.0.end = p(4, 0));
    assert_eq!(around(&n, p(5, 0)), [0]);
    assert_eq!(around(&n, p(3, 0)), [1, 0]);
    n.edit(1, |r| r.0 = region((6, 0), (8, 0), 1).0);
    assert_eq!(around(&n, p(3, 0)), [0]);
    assert_eq!(around(&n, p(7, 0)), [1, 0]);
}

#[test]
fn one_name_declared_many_ways_is_found_as_declared() {
    let fa = parse("package run;\nsub run { }\nour $run = 1;\npackage Other;\nsub run { }\n");
    let kinds: Vec<SymKind> = fa.symbols().named("run").map(|s| s.kind).collect();
    assert_eq!(kinds, [SymKind::Package, SymKind::Sub, SymKind::Sub]);
    let ids: Vec<SymbolId> = fa.symbols().named("run").map(|s| s.id).collect();
    assert!(ids.is_sorted());
    let row = |pkg| fa.symbols().callables_in("run", Some(pkg)).map(|s| s.selection_span.start.row).collect::<Vec<_>>();
    assert_eq!(row("run"), [1]);
    assert_eq!(row("Other"), [4]);
    assert!(row("Nowhere").is_empty());
}

/// The row of the declaration a use of `$x` at `at` in `package` names.
fn declared_for(fa: &FileAnalysis, at: Point, package: &str) -> Option<usize> {
    let scope = fa.scope_at(at).unwrap();
    match fa.symbols().variable_in_force("$x", scope, at, package, FieldsSeen::AsDeclared) {
        ScopeHolds::Declared(id) => Some(fa.symbol(id).selection_span.start.row),
        ScopeHolds::Gated | ScopeHolds::Nothing => None,
    }
}

#[test]
fn a_use_names_the_last_declaration_before_it() {
    let fa = parse("my $x = 1;\nmy $x = 2;\nprint $x;\nmy $x = 3;\n");
    assert_eq!(declared_for(&fa, p(2, 6), "main"), Some(1));
    assert_eq!(declared_for(&fa, p(1, 0), "main"), Some(0), "the next one is not in force yet");
    assert_eq!(declared_for(&fa, p(0, 0), "main"), None);
}

#[test]
fn an_our_of_another_package_is_passed_over() {
    let fa = parse("package A;\nour $x = 1;\npackage B;\nour $x = 2;\nprint $x;\n");
    assert_eq!(declared_for(&fa, p(4, 6), "B"), Some(3));
    assert_eq!(declared_for(&fa, p(4, 6), "A"), Some(1));
    assert_eq!(declared_for(&fa, p(4, 6), "C"), None);
}

#[test]
fn a_fact_at_the_keyword_is_about_the_variable_declared_there() {
    let fa = parse("my $x = 1;\nmy $x = 2;\n");
    let opened = |at| fa.symbols().variable_opened_at("$x", ScopeId(0), at, "main").map(|id| fa.symbol(id).selection_span.start.row);
    assert_eq!(opened(p(0, 0)), Some(0));
    assert_eq!(opened(p(1, 0)), Some(1));
    assert_eq!(opened(p(0, 9)), None, "past the first, before the second");
}

#[test]
fn a_fact_at_a_fields_keyword_is_about_the_field() {
    let fa = parse("use v5.38;\nuse feature 'class';\nclass P {\n  field $x = 1;\n  field $y = 2;\n  method m { $x }\n}\n");
    let field = fa.symbols().named("$x").find(|s| s.kind == SymKind::Field).unwrap();
    let opened = |name: &str, row| fa.symbols().variable_opened_at(name, field.scope, p(row, 2), "P");
    assert_eq!(opened("$x", 3), Some(field.id));
    assert_eq!(opened("$x", 4), None, "another field's statement");
}

#[test]
fn a_key_is_found_under_its_new_owner_once_edited() {
    let mut fa = parse("package A;\nsub make { return { size => 1 } }\n");
    let made = HashKeyOwner::Sub { package: Some("A".into()), name: "make".into() };
    let class = |c: &str| HashKeyOwner::Class(c.into());
    let found = |fa: &FileAnalysis, o: &HashKeyOwner| fa.symbols().keys_of(o).map(|s| s.name.clone()).collect::<Vec<_>>();
    assert_eq!(found(&fa, &made), ["size"]);
    assert_eq!(found(&fa, &class("A")), ["size"], "a class lookup finds its callables' keys");
    let id = fa.symbols().keys_named("size").next().unwrap().id;
    fa.symbols.edit(id, |s| {
        if let SymbolDetail::HashKeyDef { owner, .. } = s.detail {
            *owner = HashKeyOwner::Class("B".into());
        }
    });
    assert!(found(&fa, &made).is_empty());
    assert!(found(&fa, &class("A")).is_empty());
    assert_eq!(found(&fa, &class("B")), ["size"]);
    assert_eq!(fa.symbols().slots_of("size", "B").count(), 1);
}

#[test]
fn a_type_is_found_by_its_last_segment() {
    let fa = parse("package App::Users;\npackage App::Admin::Users;\npackage App::UsersList;\n");
    let names: Vec<&str> = fa.symbols().types_with_leaf("Users", fa.names()).map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["App::Users", "App::Admin::Users"]);
}

#[test]
fn a_constructor_is_found_by_its_class() {
    let fa = parse("package A;\nsub new { }\nsub run { }\npackage B;\nsub new { }\n");
    let rows = |c| fa.symbols().constructors_in(Some(c)).map(|s| s.selection_span.start.row).collect::<Vec<_>>();
    assert_eq!(rows("A"), [1]);
    assert_eq!(rows("B"), [4]);
}

#[test]
fn the_refs_starting_at_a_point_come_in_ref_order() {
    let fa = parse("my $x = {};\n$x->{a}{b};\n");
    let here: Vec<Span> = fa.refs().starting_at(p(1, 0)).map(|r| r.span).collect();
    assert!(!here.is_empty() && here.iter().all(|s| s.start == p(1, 0)));
    assert!(fa.refs().starting_at(p(1, 1)).all(|r| r.span.start == p(1, 1)));
}

#[test]
fn a_fact_stated_over_a_region_that_holds_it_adds_nothing() {
    let span = |a: usize, b: usize| Span { start: p(a, 0), end: p(b, 0) };
    let mut held: HeldRegions<&str> = HeldRegions::default();
    assert!(held.hold("x", span(2, 5)));
    assert!(!held.hold("x", span(3, 4)), "inside");
    assert!(held.hold("y", span(3, 4)), "another fact");
    assert!(held.hold("x", span(4, 8)), "past its end");
    assert!(held.hold("x", span(0, 9)), "around both");
    assert!(!held.hold("x", span(4, 8)));
}

#[test]
fn a_deep_nest_that_ended_is_passed_over() {
    // 0 holds a nest of thirty that closes at row 5; 31 follows it.
    let nest = (1..=30).map(|i| region((1, i), (5, 60 - i), i as u32));
    let all = std::iter::once(region((0, 0), (9, 0), 0)).chain(nest).chain([region((7, 0), (8, 0), 31)]);
    let n = Nested::from(all.collect::<Vec<_>>());
    assert_eq!(around(&n, p(6, 0)), [0]);
    assert_eq!(around(&n, p(7, 5)), [31, 0]);
    assert_eq!(around(&n, p(5, 32)), (0..=28).rev().collect::<Vec<u32>>());
}

#[test]
fn the_ref_at_a_point_is_the_innermost_around_it() {
    let fa = parse("package P;\nsub go { my ($self, $k) = @_; $self->{$k}->run($k); }\n");
    let key = p(1, "sub go { my ($self, $k) = @_; $self->{$".len());
    assert_eq!(fa.ref_at(key).map(|r| r.target_name.as_str()), Some("$k"));
    let around: Vec<Span> = fa.refs().around(key).map(|r| r.span).collect();
    assert!(around.len() > 1, "the call and the key hold it too: {around:?}");
    assert!(around.iter().all(|s| contains_point(s, key)));
    assert!(fa.refs().around(p(0, 0)).next().is_none());
}

#[test]
fn the_symbol_at_a_point_is_the_first_written_there() {
    let fa = parse("package P;\nuse Moo;\nhas size => (is => 'ro');\nsub go { 1 }\n");
    assert_eq!(fa.symbol_at(p(3, 5)).map(|s| s.name.as_str()), Some("go"));
    let stacked: Vec<SymbolId> = fa.symbols().written_around(p(2, 5)).map(|s| s.id).collect();
    assert!(stacked.len() > 1, "an accessor and a key from one token");
    assert_eq!(fa.symbol_at(p(2, 5)).map(|s| s.id), stacked.iter().min().copied());
    assert!(fa.symbol_at(p(3, 0)).is_none());
}

#[test]
fn the_refs_inside_a_body_are_that_bodys() {
    let fa = parse("sub a { b(); c(); }\nsub b { c(); }\nsub c { 1 }\n");
    let called = |name: &str| {
        let body = fa.symbols().callables_named(name).next().unwrap().span;
        fa.refs().inside(body).filter(|r| matches!(r.kind, RefKind::FunctionCall)).map(|r| r.target_name.as_str()).collect::<Vec<_>>()
    };
    assert_eq!(called("a"), ["b", "c"]);
    assert_eq!(called("b"), ["c"]);
    assert!(called("c").is_empty());
}

#[test]
fn an_accessor_leads_to_the_attribute_its_name_embeds() {
    let mut made = AttrProjections::default();
    let accessor = |class: &str, attr: &str, method: &str| AttrProjection::accessor(class.into(), attr.into(), method.into());
    made.push(accessor("A", "size", "has_size"));
    made.push(accessor("A", "size", "is_ready"));
    made.push(accessor("A", "size", "size"));
    assert_eq!(made.attr_of_accessor("A", "has_size"), Some("size"));
    assert_eq!(made.attr_of_accessor("A", "is_ready"), None, "embeds nothing: a method of its own");
    assert_eq!(made.attr_of_accessor("A", "size"), None, "the attribute itself");
    assert_eq!(made.attr_of_accessor("B", "has_size"), None);
    assert_eq!(made.of("A", "size").count(), 3);
    assert!(!made.has_slot("A", "size"));
    made.push(AttrProjection { class: "A".into(), attr: "size".into(), kind: AttrProjectionKind::InternalKey });
    assert!(made.has_slot("A", "size"), "made after an answer");
}

/// A file has several analyses at once, each with its own bag: every one of
/// them is of the file, and one of the same text at another path is not.
/// Told apart by bag, a file consults its own copies as other files.
#[test]
fn every_copy_of_a_file_is_that_file() {
    use crate::util::canonical_path::CanonicalPath;
    let src = "package A; sub new { bless {}, shift }\n1;\n";
    let held = |path: &str| CachedModule::new(CanonicalPath::fixture(path), std::sync::Arc::new(parse(src)));
    let (saved, other) = (held("/t/A.pm"), held("/t/B.pm"));
    let mut edited = parse(src);
    edited.set_origin(Some(std::path::Path::new("/t/A.pm")));
    assert_ne!(saved.analysis.witnesses.id(), edited.witnesses.id());
    assert!(saved.is_file_of(edited.origin(), edited.witnesses.id()));
    assert!(!other.is_file_of(edited.origin(), edited.witnesses.id()));
    // An analysis of no named file is itself alone.
    assert!(saved.is_file_of(None, saved.analysis.witnesses.id()));
    assert!(!saved.is_file_of(None, edited.witnesses.id()));
}
