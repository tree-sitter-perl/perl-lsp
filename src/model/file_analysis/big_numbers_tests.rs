//! What the big-numbers plugin says of Math::BigInt's family, read as an
//! editor reads it. The stubs have no bodies, so every answer is the plugin's.

use super::*;
use std::path::PathBuf;
use std::sync::Arc;
use tree_sitter::Point;

use crate::index::module_index::ModuleIndex;

const BIG_INT: &str = "package Math::BigInt;
sub new { my $class = shift; return bless {}, $class }
sub copy {}
sub badd {}
sub bmul {}
sub bdiv {}
sub bnan {}
sub bstr {}
sub from_hex {}
sub from_base {}
1;
";
const BIG_FLOAT: &str = "package Math::BigFloat;
sub new { my $class = shift; return bless {}, $class }
sub copy {}
sub bsqrt {}
sub from_ieee754 {}
1;
";
const MONEY: &str = "package My::Money;
use parent 'Math::BigFloat';
1;
";

fn build(source: &str) -> FileAnalysis {
    let tree = crate::build::builder::create_parser().parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

/// What an editor shows of each variable at the end of `code`.
fn shown(code: &str, vars: &[&str]) -> Vec<String> {
    let idx = ModuleIndex::new_for_test();
    for (path, source) in [("Math/BigInt.pm", BIG_INT), ("Math/BigFloat.pm", BIG_FLOAT), ("My/Money.pm", MONEY)] {
        idx.register_workspace_module(PathBuf::from("/shop").join(path), Arc::new(build(source)));
    }
    let fa = build(code);
    let end = crate::model::witnesses::ReadPoint::position(Point::new(code.matches('\n').count(), 0));
    vars.iter()
        .map(|var| {
            fa.variable_type_whole(var, end, Some(&idx))
                .and_then(|t| fa.shown(t, Some(&idx)))
                .map_or("unknown".to_string(), format_inferred_type)
        })
        .collect()
}

#[test]
fn a_chain_of_arithmetic_is_the_number_it_starts_from() {
    let code = "use Math::BigInt;\nuse Math::BigFloat;\n\
                my $x = Math::BigInt->new(7);\nmy $y = $x->copy->bmul(2)->badd(1);\n\
                my $z = Math::BigFloat->new('2.5')->bsqrt;\n";
    assert_eq!(shown(code, &["$y", "$z"]), ["Math::BigInt", "Math::BigFloat"]);
}

#[test]
fn a_subclass_keeps_its_class() {
    let code = "use My::Money;\nmy $m = My::Money->new(3)->copy->bsqrt;\n";
    assert_eq!(shown(code, &["$m"]), ["My::Money"]);
}

#[test]
fn a_verb_called_on_the_class_makes_a_number() {
    let code = "use Math::BigInt;\nmy $n = Math::BigInt->bnan;\nmy $s = Math::BigInt->badd(1, 2);\n";
    assert_eq!(shown(code, &["$n", "$s"]), ["Math::BigInt", "Math::BigInt"]);
}

#[test]
fn a_division_gives_the_rest_too_in_list_context() {
    let code = "use Math::BigInt;\nmy $x = Math::BigInt->new(7);\n\
                my ($q, $r) = $x->copy->bdiv(2);\nmy $h = $x->copy->bdiv(2);\n";
    assert_eq!(shown(code, &["$q", "$r", "$h"]), ["Math::BigInt", "Math::BigInt", "Math::BigInt"]);
}

#[test]
fn every_constructor_makes_a_number_of_its_class() {
    let code = "use Math::BigInt;\nuse Math::BigFloat;\nuse My::Money;\n\
                my $h = Math::BigInt->from_hex('ff');\nmy $b = Math::BigInt->from_base('zz', 36);\n\
                my $f = Math::BigFloat->from_ieee754('abcd', 'binary32');\nmy $m = My::Money->from_ieee754('abcd', 'binary32');\n";
    assert_eq!(shown(code, &["$h", "$b", "$f", "$m"]), ["Math::BigInt", "Math::BigInt", "Math::BigFloat", "My::Money"]);
}
