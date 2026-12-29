//! A generic type applied to its arguments (`Box<Widget>`): how one is read
//! from a spelling, matched against a template and substituted into; and the
//! chains a fluent accessor or a helper hands a type along.

use super::*;
use std::path::PathBuf;
use std::sync::Arc;
use tree_sitter::{Parser, Point, Tree};

use crate::model::file_analysis::ParametricType;
use crate::index::module_index::ModuleIndex;

fn parse(source: &str) -> FileAnalysis {
    let mut parser = Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

/// Parse + build, returning both the FA and the tree. The
/// hash-key-arg consumer in `find_definition` needs the tree to
/// know cursor-on-key vs cursor-on-method, so most tests here
/// thread it through.
fn parse_with_tree(source: &str) -> (FileAnalysis, Tree) {
    let mut parser = Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    let fa = crate::build::builder::build(&tree, source.as_bytes());
    (fa, tree)
}

/// Locate `needle` in `source` and return a Point at the FIRST
/// character past its start (so a needle of `"name =>"` lands the
/// cursor on the `n` of `name`). Panics on miss — fixtures are
/// small enough that ambiguity is a test bug.
fn point_at(source: &str, needle: &str) -> Point {
    let byte = source
        .find(needle)
        .unwrap_or_else(|| panic!("needle {:?} not in source:\n{}", needle, source));
    let row = source[..byte].matches('\n').count();
    let col = byte - source[..byte].rfind('\n').map(|i| i + 1).unwrap_or(0);
    Point::new(row, col)
}

/// **CROSS-FILE fluent accessor inherited from a CPAN parent.** This
/// is the real crm gap, not reproducible single-file: the fluent
/// `app` accessor lives on CPAN `Minion` (a *workspace/dependency*
/// module here), `GenericCo::Minion` inherits it, and the open file does
/// `my $minion = GenericCo::Minion->new->app($app)`. The `->app(...)` hop
/// must resolve the inherited fluent-writer return THROUGH the
/// cross-file parent so the chain keeps ClassName(GenericCo::Minion).
/// When this fails, `$minion` is untyped and the helper closure that
/// returns it produces no type, so `$c->minion->enqueue` never
/// dispatches.
#[test]
fn cross_file_inherited_fluent_chain_types_lexical() {
    let parent_src = "
package Minion;
use Mojo::Base 'Mojo::EventEmitter';
has app => sub { 1 }, weak => 1;
has 'backend';
sub enqueue { my $self = shift; return 1; }
1;
";
    let child_src = "
package GenericCo::Minion;
use Mojo::Base 'Minion';
sub class_for_task { my $self = shift; return 'X'; }
1;
";
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(
        PathBuf::from("/tmp/cf_minion.pm"),
        Arc::new(parse(parent_src)),
    );
    idx.register_workspace_module(
        PathBuf::from("/tmp/cf_clove_minion.pm"),
        Arc::new(parse(child_src)),
    );

    let consumer_src = "
package MyApp::Plugin;
use Mojo::Base 'Mojolicious::Plugin';
sub register {
    my ($self, $app) = @_;
    my $minion = GenericCo::Minion->new(Pg => 1)->app($app);
    my $after = 1;
}
1;
";
    let mut fa = parse(consumer_src);
    fa.enrich_imported_types_with_keys(Some(&idx));
    let pt = point_at(consumer_src, "$after");
    let minion_t = fa.inferred_type_via_bag_ctx("$minion", crate::model::witnesses::ReadPoint::position(pt), Some(&idx));
    assert_eq!(
        minion_t,
        Some(InferredType::ClassName(ObjectOf::exactly("GenericCo::Minion"))),
        "`my $$minion = GenericCo::Minion->new->app($$app)` must type $$minion as \
         GenericCo::Minion — the inherited fluent `app` writer (on the cross-file \
         parent Minion) returns the invocant class. got: {:?}",
        minion_t,
    );
}

/// In-file baseline for the cross-file pin above: a fluent Mojo::Base
/// `has` accessor called with an arg (`->configured(1)`) returns the
/// invocant class, so the chain `LocalThing->new->configured(1)` types
/// `$thing` as LocalThing.
#[test]
fn fluent_chain_lexical_is_typed() {
    let src = "
package LocalThing;
use Mojo::Base -base;
has 'configured';
sub greet { my $self = shift; return 'hi'; }

package Main;
my $thing = LocalThing->new->configured(1);
my $after = 1;
";
    let fa = parse(src);
    let pt = point_at(src, "$after");
    assert_eq!(
        fa.inferred_type_via_bag("$thing", pt),
        Some(InferredType::ClassName(ObjectOf::exactly("LocalThing"))),
        "`my $$thing = LocalThing->new->configured(1)` must type \
         $$thing as LocalThing — the fluent `has` accessor returns \
         ClassName(current_package). raw: {:?}",
        fa.inferred_type_via_bag("$thing", pt),
    );
}

/// **End-to-end: Mojo helper whose closure returns a closed-over
/// fluent-chain lexical.** This is the crm `minion` shape, made
/// self-contained: `my $thing = LocalThing->new->configure(...);
/// $app->helper(thing => sub {{ $thing }})`. A controller's
/// `$c->thing->greet` must reach `LocalThing::greet`. The helper's
/// synthesized Method edges to the anon-sub body; the body's last
/// (and only) expr is the closed-over `$thing`; so `$c->thing`
/// resolves to LocalThing and `->greet` goto-defs into it. The
/// load-bearing hop is the implicit-return Variable lookup
/// scope-walking OUT of the anon-sub body to the enclosing `my
/// $thing`.
#[test]
fn mojo_helper_returning_closed_over_lexical_composes() {
    let src = "
package LocalThing;
use Mojo::Base -base;
has 'configured';
sub greet { my $self = shift; return 'hi'; }

package MyApp;
use Mojo::Base 'Mojolicious';
my $app;
my $thing = LocalThing->new->configured(1);
$app->helper(thing => sub { $thing });

package MyApp::Controller::X;
use Mojo::Base 'Mojolicious::Controller';
sub action {
    my $c = shift;
    $c->thing->greet;
}
1;
";
    let (fa, _tree) = parse_with_tree(src);
    let pt = point_at(src, "greet;");
    let def = fa.find_definition(pt, None);
    assert!(
        def.is_some(),
        "`$$c->thing->greet` must resolve to LocalThing::greet — the \
         helper's closure returns the closed-over fluent-chain lexical \
         $$thing (typed LocalThing). got: {:?}",
        def,
    );
    // `greet` is declared on `sub greet` (row 4, 0-based).
    assert_eq!(def.unwrap().start.row, 4);
}

// ---- ParametricType::Instance (the template-instance flavor) ----
// Shape pins per the parametric-types ADR test discipline: one pin per
// load-bearing variant so a refactor to a single-class encoding can't
// silently drop the carried args (slice (c)'s substitution witness).

#[test]
fn instance_peel_carries_base_and_args() {
    use crate::model::file_analysis::InferredType;
    let p = ParametricType::instance_from_spelling("Box<Widget>").expect("peels");
    let ParametricType::Instance { ref base, ref args } = p;
    assert_eq!(base, "Box");
    assert_eq!(args, &[InferredType::ClassName("Widget".into())]);
    // dispatch axis = the base; presentation keeps the args
    assert_eq!(p.class_name(), Some("Box"));
    assert_eq!(format_inferred_type(&InferredType::Parametric(p.clone())), "Box<Widget>");
}

#[test]
fn instance_peel_recurses_and_canonicalizes() {
    use crate::model::file_analysis::InferredType;
    let p = ParametricType::instance_from_spelling(
        "std::map< std::string ,  Buf<unsigned long> >",
    )
    .expect("peels");
    // base keys unqualified (annot_type's last-`::`-segment discipline);
    // arg spellings stay verbatim, whitespace-canonical
    assert_eq!(p.class_name(), Some("map"));
    assert_eq!(format_inferred_type(&InferredType::Parametric(p.clone())), "map<std::string, Buf<unsigned long>>");
    let ParametricType::Instance { ref args, .. } = p;
    assert!(
        matches!(&args[1], InferredType::Parametric(ParametricType::Instance { base, .. }) if base == "Buf"),
        "template-shaped arg recurses into its own Instance: {:?}",
        args[1],
    );
    // leaf args stay UNINTERPRETED spellings (`int` is not folded to
    // Numeric): substitution is the instantiation-typing slice's job, and
    // a specialization is found by the source text.
    let q = ParametricType::instance_from_spelling("vec<int>").unwrap();
    let ParametricType::Instance { ref args, .. } = q;
    assert_eq!(args, &[InferredType::ClassName("int".into())]);
}

#[test]
fn instance_peel_rejects_non_template_spellings() {
    for s in ["Widget", "unsigned long", "Box<", "Box<>", "a<b", "operator<<", "1<2>"] {
        assert!(
            ParametricType::instance_from_spelling(s).is_none(),
            "must not peel {s:?}",
        );
    }
}

// ---- slice (c): pattern matching + substitution (Model layer) ----

#[test]
fn match_template_pattern_binds_scores_and_rejects() {
    use crate::model::file_analysis::{match_template_pattern, InferredType};
    let peel = |s: &str| ParametricType::instance_from_spelling(s).unwrap();
    let params = vec!["T".to_string()];

    // bare-param arg binds the whole concrete arg
    let (b, s_bare) =
        match_template_pattern(&peel("c<T, char>"), &params, &peel("c<int, char>")).unwrap();
    assert_eq!(b, vec![InferredType::ClassName("int".into())]);

    // embedded param (`T*`) anchors on the literal suffix
    let (b, s_ptr) =
        match_template_pattern(&peel("c<T*, char>"), &params, &peel("c<int*, char>")).unwrap();
    assert_eq!(b, vec![InferredType::ClassName("int".into())]);
    assert!(s_ptr > s_bare, "structure around the hole is more specific");

    // nested instance recurses (the formatter<vector<T>> shape)
    let (b, _) = match_template_pattern(
        &peel("c<vector<T>, char>"),
        &params,
        &peel("c<vector<Widget>, char>"),
    )
    .unwrap();
    assert_eq!(b, vec![InferredType::ClassName("Widget".into())]);

    // literal mismatch / arity mismatch / unbound param all reject
    assert!(match_template_pattern(&peel("c<T, char>"), &params, &peel("c<int, wchar>")).is_none());
    assert!(match_template_pattern(&peel("c<T>"), &params, &peel("c<int, char>")).is_none());
    assert!(match_template_pattern(&peel("c<int, char>"), &params, &peel("c<int, char>")).is_none(),
        "param never bound -> no substitution basis");

    // inconsistent re-binding rejects (`c<T, T>` vs `c<int, char>`)
    assert!(match_template_pattern(&peel("c<T, T>"), &params, &peel("c<int, char>")).is_none());
    // …and a consistent one binds once
    let (b, _) =
        match_template_pattern(&peel("c<T, T>"), &params, &peel("c<int, int>")).unwrap();
    assert_eq!(b, vec![InferredType::ClassName("int".into())]);
}

#[test]
fn substitute_type_params_walks_structure() {
    use crate::model::file_analysis::{substitute_type_params, InferredType};
    let params = vec!["T".to_string()];
    let args = vec![InferredType::ClassName("int".into())];
    let t = InferredType::ClassName("T".into());
    assert_eq!(
        substitute_type_params(&t, &params, &args),
        InferredType::ClassName("int".into())
    );
    let nested = InferredType::Parametric(
        ParametricType::instance_from_spelling("vector<T>").unwrap(),
    );
    assert_eq!(
        substitute_type_params(&nested, &params, &args),
        InferredType::Parametric(ParametricType::instance_from_spelling("vector<int>").unwrap())
    );
    // non-param leaves and unrelated shapes pass through untouched
    let plain = InferredType::ClassName("Widget".into());
    assert_eq!(substitute_type_params(&plain, &params, &args), plain);
}

/// A parameterised type in a hover's prose survives a Markdown client,
/// which would otherwise read `<Product>` as an HTML tag and drop it.
#[test]
fn a_parameterised_type_is_markdown_prose_in_hover() {
    use crate::model::file_analysis::{markdown_prose, Shown};
    let row = Shown::from(InferredType::Parametric(ParametricType::Instance { base: "ResultSet".into(), args: vec![InferredType::ClassName("Product".into())] }));
    let fa = parse("1;\n");
    assert_eq!(markdown_prose("Shop::Cart"), "Shop::Cart");
    assert_eq!(markdown_prose("ResultSet<Product>"), "ResultSet&lt;Product>");
    assert_eq!(markdown_prose("Box<int&>"), "Box&lt;int&amp;>");
    assert_eq!(
        fa.callable_hover_tail(Some(("class", "Box<int>")), Some(&row), None, None),
        "\n\n*class Box&lt;int>*\n\n*returns: ResultSet&lt;Product>*"
    );
}

/// A method DBIC's resultset has too answers for its own class, in either
/// demand; its one value is a one-value list.
#[test]
fn another_classes_all_is_not_a_resultsets() {
    let src = "package Bag;
sub new { bless {}, shift }
sub all { my $self = shift; return 'items' }
package main;
my $bag = Bag->new;
my $n = $bag->all;
my ($a) = $bag->all;
1;
";
    let fa = parse(src);
    assert_eq!(fa.inferred_type_via_bag("$n", Point::new(7, 0)), Some(InferredType::text("items")));
    assert_eq!(fa.inferred_type_via_bag("$a", Point::new(7, 0)), Some(InferredType::text("items")));
}


