//! What a call answers that passes on a value its own circle still solves.

use crate::index::module_index::ModuleIndex;
use crate::model::file_analysis::{format_type_shape, FileAnalysis};
use crate::model::witnesses::ArgCount;

fn build(src: &str) -> FileAnalysis {
    let tree = crate::build::builder::create_parser().parse(src, None).unwrap();
    let mut fa = crate::build::builder::build(&tree, src.as_bytes());
    fa.set_origin(Some(std::path::Path::new("/w/T.pm")));
    fa
}

fn returned(src: &str, name: &str) -> String {
    let idx = ModuleIndex::keeping_rows_for_test(Default::default());
    idx.insert_workspace_for_test("/w/T.pm".into(), build(src));
    match build(src).sub_return_type_at_arity_ctx(name, ArgCount::Exactly(0), Some(&idx)) {
        Some(t) => format_type_shape(&t),
        None => "-".into(),
    }
}

/// Four methods hand `$r` on to the next one or two; the last answers with
/// it. More calls than are asked by name, so the later ones are asked for
/// what `$r` is.
const CIRCLE: &str = "package T;\n\
    sub new { my $class = shift; return bless {}, $class }\n\
    sub a { my ($x, $r) = @_; while (more()) { $r = $x->b($r); $r = $x->c($r); } return $r }\n\
    sub b { my ($x, $r) = @_; while (more()) { $r = $x->c($r); $r = $x->d($r); } return $r }\n\
    sub c { my ($x, $r) = @_; while (more()) { $r = $x->d($r); $r = $x->a($r); } return $r }\n\
    sub d { my ($x, $r) = @_; while (more()) { $r = $x->a($r); $r = $x->b($r); } return $r }\n\
    sub words { return T->new->a('w') }\n\
    sub lists { return T->new->a([1]) }\n1;\n";

#[test]
fn an_argument_handed_round_a_circle_comes_back_as_it_went_in() {
    assert_eq!(returned(CIRCLE, "words"), "'w'");
    assert_eq!(returned(CIRCLE, "lists"), "Sequence<Numeric|…, unknown…>");
}

/// One method adds to what is handed round, and every one of them answers with
/// that too. A hash passed to a method may come back changed, so its key is
/// told as perhaps there.
#[test]
fn what_one_method_hands_on_reaches_them_all() {
    let src = CIRCLE.replace("$r = $x->a($r); $r = $x->b($r);", "$r = $x->a($r); $r = $x->b({ k => 1 });");
    assert_eq!(returned(&src, "words"), "{ k?: Numeric|…, … }|'w'");
}

/// The argument is one container deeper each call, however often the method
/// calls itself.
#[test]
fn an_argument_wrapped_once_more_each_call_is_a_recursive_type() {
    let src = "package T;\n\
        sub new { my ($class, $host) = @_; return $class->new({ host => $host }) unless ref $host; return bless $host, $class }\n\
        sub made { return T->new('h') }\n\
        sub wrap { my ($x, $r) = @_; return $r if done(); return $x->wrap([$r]) }\n\
        sub wrapped { return T->wrap('w') }\n1;\n";
    assert_eq!(returned(src, "made"), "T");
    let wrapped = "Sequence<Sequence<μT1. Sequence<T1, unknown…>|'w'|…, unknown…>|'w'>|'w'";
    assert_eq!(returned(src, "wrapped"), wrapped);
}

/// Asked after others that pass their own, it is the same type.
#[test]
fn a_wrapped_argument_is_told_the_same_whatever_was_asked_before() {
    let src = "package T;\n\
        sub wrap { my ($x, $r) = @_; return $r if done(); return $x->wrap([$r]) }\n\
        sub first { return T->wrap('v') }\n\
        sub wrapped { return T->wrap('w') }\n1;\n";
    let _scope = crate::model::witnesses::FoldMemoScope::enter();
    returned(src, "wrap");
    returned(src, "first");
    let wrapped = "Sequence<Sequence<μT1. Sequence<T1, unknown…>|'w'|…, unknown…>|'w'>|'w'";
    assert_eq!(returned(src, "wrapped"), wrapped);
}

/// Cost: eight methods that each hand what they make on to two others are
/// read once for each value they are handed, and not once for every way through
/// them, as they would be if each call passed its argument by name.
#[test]
fn an_argument_handed_round_costs_what_the_calls_do() {
    let methods = 8;
    let subs: String = (0..methods)
        .map(|i| {
            let (one, two) = ((i + 1) % methods, (i + 2) % methods);
            format!(
                "sub m{i} {{ my ($x, $r) = @_; my $y = (ref $x)->new;\n\
                 while ($r) {{ $x = $x->mul($y)->m{one}($r); $y = $y->mul($x)->m{two}($x) }}\n\
                 return $x }}\n"
            )
        })
        .collect();
    let src = format!(
        "package T;\nsub new {{ my $class = shift; return bless {{}}, $class }}\n\
         sub mul {{ my ($x, $y) = @_; $x = $x->m0($y) if ref $y; return $x }}\n\
         {subs}sub start {{ return T->new->m0(1) }}\n1;\n"
    );
    let _query = crate::util::query_budget::enter();
    assert_eq!(returned(&src, "start"), "T|…");
    let work = crate::util::query_budget::used().work;
    assert!(work < 600_000, "{work}");
}
