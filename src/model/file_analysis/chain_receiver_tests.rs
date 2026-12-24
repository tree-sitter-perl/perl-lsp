//! Which class a chained call dispatches on: the value at its receiver's
//! own span, never an earlier hop's and never the outer call's.

use super::*;
use tree_sitter::Parser;

fn parse(source: &str) -> FileAnalysis {
    let mut parser = Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

/// Find the index of the (last) ref whose `target_name` matches and
/// whose kind matches the predicate. Test helper — multiple refs may
/// share a name across a chain (e.g. `Foo->new->new` would have two
/// `new` MethodCalls), but our fixtures keep names unique.
fn ref_idx<F: Fn(&RefKind) -> bool>(fa: &FileAnalysis, name: &str, kind_pred: F) -> usize {
    fa.refs
        .iter()
        .enumerate()
        .find(|(_, r)| r.target_name == name && kind_pred(&r.kind))
        .map(|(i, _)| i)
        .unwrap_or_else(|| {
            panic!(
                "no ref with target_name={:?} matching predicate; refs: {:?}",
                name,
                fa.refs.iter().map(|r| (&r.target_name, &r.kind)).collect::<Vec<_>>(),
            )
        })
}

fn is_method_call(k: &RefKind) -> bool {
    matches!(k, RefKind::MethodCall { .. })
}

/// `Foo->new->bar()`: `bar`'s receiver is exactly the inner `Foo->new`
/// call, never the outer `bar`.
#[test]
fn the_receiver_is_the_inner_call() {
    let fa = parse(
        r#"
package Foo;
sub new { bless {}, shift }
sub bar { 1 }
package main;
Foo->new->bar();
"#,
    );
    let bar = &fa.refs[ref_idx(&fa, "bar", is_method_call)];
    assert_eq!(fa.receiver_classes(bar, None, ReceiverPolicy::Navigate).single().map(str::to_string).as_deref(), Some("Foo"));
}

/// `make_b()->touch()`: the function ref spans only its name; the
/// receiver's value is the whole call's `Expr`.
#[test]
fn a_function_call_receiver_reads_the_whole_calls_value() {
    let fa = parse(
        r#"
sub make_b { bless {}, 'B' }
make_b()->touch();
"#,
    );
    let touch = &fa.refs[ref_idx(&fa, "touch", is_method_call)];
    assert_eq!(fa.receiver_classes(touch, None, ReceiverPolicy::Navigate).single().map(str::to_string).as_deref(), Some("B"));
}

/// A receiver that is no call: a bareword class, or a variable.
#[test]
fn a_class_name_and_a_variable_are_receivers() {
    let fa = parse(
        r#"
package Bar;
sub new { bless {}, shift }
sub m { 1 }
sub n { 1 }
package main;
Bar->n();
my $x = Bar->new;
$x->m();
"#,
    );
    for name in ["n", "m"] {
        let r = &fa.refs[ref_idx(&fa, name, is_method_call)];
        assert_eq!(fa.receiver_classes(r, None, ReceiverPolicy::Navigate).single().map(str::to_string).as_deref(), Some("Bar"));
    }
}

/// A chain that starts with a function call (`create_user(5)->name->baz`):
/// `baz`'s receiver is `create_user(5)->name`, so `baz` dispatches on what
/// `name` returns, not on what `create_user` returns.
#[test]
fn a_chain_from_a_function_call_dispatches_on_the_last_hop() {
    let fa = parse(
        "package Bar; sub new { bless {}, shift } sub baz {}
package Foo; sub new { bless {}, shift } sub name { return Bar->new }
package main;
sub create_user { return Foo->new }
create_user(5)->name->baz;
",
    );
    let class = |name: &str| fa.receiver_classes(&fa.refs[ref_idx(&fa, name, is_method_call)], None, crate::model::file_analysis::ReceiverPolicy::Navigate).single().map(str::to_string);
    assert_eq!(class("name").as_deref(), Some("Foo"), "the function call is the whole receiver");
    assert_eq!(class("baz").as_deref(), Some("Bar"), "the receiver is the chain's last hop");
}

/// When the last hop's value is unknown, the receiver is unknown: the
/// call at the chain's start must not stand in for it. `name` has no
/// return the file can see, so `baz` has no class — never `Foo`, which is
/// what `create_user` returns.
#[test]
fn an_untyped_hop_is_never_answered_by_the_chains_first_call() {
    let fa = parse(
        "package Foo; sub new { bless {}, shift } sub name { $_[0]{name} } sub baz {}
package main;
sub create_user { return Foo->new }
create_user(5)->name->baz;
my $u = Foo->new;
$u->name->baz;
",
    );
    let classes: Vec<_> = fa
        .refs
        .iter()
        .filter(|r| is_method_call(&r.kind) && r.target_name == "baz")
        .map(|r| fa.receiver_classes(r, None, crate::model::file_analysis::ReceiverPolicy::Navigate).single().map(str::to_string))
        .collect();
    assert_eq!(classes, vec![None, None], "an untyped hop leaves its receiver untyped");
}

/// The class each call to `method` dispatches on, in source order.
fn dispatches(fa: &FileAnalysis, method: &str, idx: Option<&dyn CrossFileLookup>) -> Vec<Option<String>> {
    fa.refs
        .iter()
        .filter(|r| is_method_call(&r.kind) && r.target_name == method)
        .map(|r| fa.receiver_classes(r, idx, ReceiverPolicy::Navigate).single().map(str::to_string))
        .collect()
}

/// What a sub returns can turn on what the call passes it, and the call
/// says so whether its result is used at once, inside parens or an
/// argument list, or stored first.
#[test]
fn a_call_typed_by_its_arguments_is_a_receiver() {
    let fa = parse(
        "package A; sub new { bless {}, shift } sub go { 1 }
package main;
sub same { my ($x) = @_; return $x }
my $y = same(A->new);
$y->go;
same(A->new)->go;
(same(A->new))->go;
same(same(A->new))->go;
",
    );
    assert_eq!(dispatches(&fa, "go", None), vec![Some("A".to_string()); 4]);
}

/// So does a method called on a class, and one on a stored object.
#[test]
fn a_method_typed_by_its_arguments_is_a_receiver() {
    let fa = parse(
        "package A; sub new { bless {}, shift } sub go { 1 }
package Tool; sub new { bless {}, shift } sub same { my ($self, $x) = @_; return $x }
package main;
my $t = Tool->new;
$t->same(A->new)->go;
Tool->same(A->new)->go;
Tool->new->same(A->new)->go;
",
    );
    assert_eq!(dispatches(&fa, "go", None), vec![Some("A".to_string()); 3]);
}

/// The sub, or the class it hands back, may be another file's.
#[test]
fn an_imported_call_typed_by_its_arguments_is_a_receiver() {
    use crate::index::module_index::ModuleIndex;
    let idx = ModuleIndex::new_for_test();
    let lib = parse(
        "package Lib; use Exporter 'import'; our @EXPORT_OK = ('same');
sub same { my ($x) = @_; return $x }
1;
",
    );
    idx.register_workspace_module(std::path::PathBuf::from("/tmp/Lib.pm"), std::sync::Arc::new(lib));
    let fa = parse(
        "package A; sub new { bless {}, shift } sub go { 1 }
package main;
use Lib 'same';
same(A->new)->go;
Lib::same(A->new)->go;
",
    );
    assert_eq!(dispatches(&fa, "go", Some(&idx)), vec![Some("A".to_string()); 2]);
}

/// A key read off a call is the value under the key, not the hash the call
/// returns.
#[test]
fn an_element_of_a_calls_value_is_not_the_whole_hash() {
    let fa = parse(
        "package A; sub new { bless {}, shift } sub go { 1 }
sub env { return { a => A->new, n => 1 } }
sub run { my $self = shift; $self->env->{a}->go; $self->env->{n}; }
",
    );
    assert_eq!(dispatches(&fa, "go", None), vec![Some("A".to_string())]);
    let n = fa.refs.iter().find(|r| r.target_name == "n" && r.span.start.row == 2).expect("key ref");
    // `$self->env->{n}`
    let whole = Span { start: Point::new(2, 49), end: Point::new(2, 64) };
    assert!(whole.start <= n.span.start && n.span.end <= whole.end);
    assert_eq!(fa.expr_type_at_span(whole, None), Some(InferredType::Numeric));
}

/// A chain nothing types asks each call's receiver of the call before it,
/// all the way back.
#[test]
fn a_chain_of_any_length_asks_for_its_receiver() {
    let calls: String = (0..1300).map(|i| format!("->w{i}")).collect();
    let fa = parse(&format!("package W;\nsub f {{ my ($q) = @_;\nreturn $q{calls};\n}}\n1;\n"));
    let _pass = fa.query_pass(None);
    assert_eq!(dispatches(&fa, "w1299", None), vec![None]);
}
