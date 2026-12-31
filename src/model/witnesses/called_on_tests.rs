//! What a constructor answers when nothing types the rest of its body: the
//! class it was called on goes in there, at every call of it
//! (`ReducerRegistry::constructed_on`; Lean `HalfKnown.lean`).

use crate::index::module_index::ModuleIndex;
use crate::model::file_analysis::{format_type_shape, FileAnalysis};

pub(super) fn build(path: &str, src: &str) -> FileAnalysis {
    let tree = crate::build::builder::create_parser().parse(src, None).unwrap();
    let mut fa = crate::build::builder::build(&tree, src.as_bytes());
    fa.set_origin(Some(std::path::Path::new(path)));
    fa
}

/// What `my $x = <call>` holds, `classes` written in the asking file or in
/// one of their own.
pub(super) fn made(classes: &str, call: &str, apart: bool) -> String {
    let idx = ModuleIndex::new_for_test();
    let asks = format!("package main;\nmy $x = {call};\n1;\n");
    let asker = match apart {
        true => {
            idx.insert_workspace_for_test("/w/Lib.pm".into(), build("/w/Lib.pm", classes));
            asks
        }
        false => format!("{classes}{asks}"),
    };
    held(&idx, &asker)
}

/// What `my $x = <call>` holds in a file of its own, with `idx`.
pub(super) fn asked(idx: &ModuleIndex, call: &str) -> String {
    held(idx, &format!("package main;\nmy $x = {call};\n1;\n"))
}

fn held(idx: &ModuleIndex, asker: &str) -> String {
    let fa = build("/w/use.pl", asker);
    let end = tree_sitter::Point::new(asker.lines().count() - 1, 0);
    let t = fa.inferred_type_via_bag_ctx("$x", crate::model::witnesses::ReadPoint::position(end), Some(idx));
    t.map_or("-".into(), |t| format_type_shape(&t))
}

const KIDS: &str = "package Kid1;\nsub new { my $class = shift; return Thing::Unseen::build($class) }\n\
    package Kid2;\nsub new { my $class = shift; return Meta2->new->mk($class) }\n\
    package Meta2;\nsub new { my $c = shift; return bless {}, $c }\n\
    sub mk { my ($s, $k) = @_; return $s->{x} if $s->{y}; return Meta2->new }\n";

/// A body that says nothing may return anything, so the class is a guess
/// beside `…`; one that says a part keeps it.
#[test]
fn the_class_called_on_goes_in_where_the_body_is_unknown() {
    for apart in [false, true] {
        assert_eq!(made(KIDS, "Kid1->new", apart), "Kid1|…");
        assert_eq!(made(KIDS, "Kid2->new", apart), "Kid2|Meta2|…");
        assert_eq!(made(KIDS, "Meta2->new", apart), "Meta2");
    }
}

/// Where no file writes a `new`, the object is of the class and no other.
#[test]
fn a_class_nobody_wrote_new_for_is_the_whole_answer() {
    let none = "package Bare;\nsub title { 1 }\npackage Below;\nour @ISA = ('Bare');\nsub more { 1 }\n";
    for apart in [false, true] {
        assert_eq!(made(none, "Bare->new", apart), "Bare");
        assert_eq!(made(none, "Below->new", apart), "Below");
    }
}

/// The body's own call of `new` has the class put in too, so what is called
/// on it is found: `Rec`'s own `clone` gives the `Twin`.
#[test]
fn a_constructor_that_calls_itself_has_its_class_put_in_there_too() {
    let rec = "package Rec;\nsub new { my $c = shift; return $c->new(@_)->clone if Thing::Unseen::x(); return Thing::Unseen::build($c) }\n\
        sub clone { return Twin->new }\npackage Twin;\nsub new { my $c = shift; return bless {}, $c }\n";
    for apart in [false, true] {
        assert_eq!(made(rec, "Rec->new", apart), "Rec|Twin|…");
    }
}

/// One that only calls itself never returns, which is no unknown part.
#[test]
fn a_constructor_that_only_calls_itself_never_returns() {
    let emp = "package Emp;\nsub new { my $c = shift; my $x = Emp->new; return $x }\n";
    for apart in [false, true] {
        assert_eq!(made(emp, "Emp->new", apart), "never");
    }
}

/// The calls that come back round are met the same whichever file asks.
#[test]
fn a_recursive_call_on_other_arguments_is_met_from_another_file() {
    let classes = "package Cart;\nsub new { my $c = shift; return bless {}, $c }\npackage Hat;\nsub new { my $c = shift; return bless {}, $c }\n\
        package D;\nsub f { my ($x) = @_; return $ENV{Z} ? f(Hat->new) : $x }\n\
        sub m { my ($c, $x) = @_; return $ENV{Z} ? D->m(Hat->new) : $x }\n\
        sub same { my ($c, $x) = @_; return $ENV{Z} ? D->same($x) : $x }\n\
        sub rec { my $c = shift; my $s = bless { @_ }, $c; return $ENV{Z} ? D->rec(row => Hat->new) : $s }\n";
    let held = |call: &str| [false, true].map(|apart| made(classes, call, apart));
    assert_eq!(held("D::f(Cart->new)"), ["Cart|Hat", "Cart|Hat"]);
    assert_eq!(held("D->m(Cart->new)"), ["Cart|Hat", "Cart|Hat"]);
    assert_eq!(held("D->same(Cart->new)"), ["Cart", "Cart"]);
    assert_eq!(held("D->rec(row => Cart->new)->{row}"), ["Cart|…", "Cart|…"]);
}

/// `my $to = $c ? $self : Node->new` may be two objects of one class. The
/// write through it is one write of `Node`'s slot, on the writer's own object.
#[test]
fn a_write_on_two_objects_of_a_class_is_filed_once_for_it() {
    let filed = super::one_entry_a_class(vec![("Node", false), ("Other", false), ("Node", true), ("Other", false)]);
    assert_eq!(filed, [("Node", true), ("Other", false)]);
}
