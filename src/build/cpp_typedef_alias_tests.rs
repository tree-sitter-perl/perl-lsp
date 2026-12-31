//! C/C++ `typedef` / `using` type-alias resolution as bag edges: a declared
//! type that is a typedef spelling chases the alias graph
//! (`TypeName` attachment) to its underlying leaf, instead of dying at the
//! spelling. Covers primitive aliases, `using X = Y`, alias chains, and the
//! self-referential tag typedef that must not loop.

use super::extract;
use crate::build::packs::cpp_pack;
use crate::model::file_analysis::InferredType;
use tree_sitter::Point;

fn fa(src: &str) -> crate::model::file_analysis::FileAnalysis {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_cpp::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    extract(&tree, src.as_bytes(), &cpp_pack()).unwrap().into_file_analysis()
}

#[test]
fn primitive_typedef_alias_resolves_underlying_spelling() {
    // `typedef unsigned short U16` — the underlying is a multi-word primitive
    // spelling `annot_type` doesn't fold to a lattice type, so it stays the
    // raw `ClassName("unsigned short")` leaf: hover shows the real spelling.
    let src = "\
typedef unsigned short U16;
void f() { U16 a; }
";
    let fa = fa(src);
    assert_eq!(
        fa.inferred_type_via_bag("a", Point { row: 1, column: 15 }),
        Some(InferredType::ClassName("unsigned short".into())),
    );
}

#[test]
fn using_alias_resolves() {
    let src = "\
using U16 = unsigned short;
void f() { U16 a; }
";
    let fa = fa(src);
    assert_eq!(
        fa.inferred_type_via_bag("a", Point { row: 1, column: 15 }),
        Some(InferredType::ClassName("unsigned short".into())),
    );
}

#[test]
fn alias_chain_chases_through_the_graph() {
    // `W16 → V16 → unsigned short`: each hop is an `Edge(TypeName(_))`, chased
    // by the registry's generic edge walk (edges, not values).
    let src = "\
typedef unsigned short V16;
typedef V16 W16;
void f() { W16 b; }
";
    let fa = fa(src);
    assert_eq!(
        fa.inferred_type_via_bag("b", Point { row: 2, column: 15 }),
        Some(InferredType::ClassName("unsigned short".into())),
    );
}

#[test]
fn primitive_keyword_typedef_folds_to_lattice() {
    // `typedef unsigned u32` — the underlying IS an `annot_type`-recognized
    // keyword, so the alias resolves to the value-lattice type, not a spelling.
    let src = "\
typedef unsigned u32;
void f() { u32 c; }
";
    let fa = fa(src);
    assert_eq!(
        fa.inferred_type_via_bag("c", Point { row: 1, column: 15 }),
        Some(InferredType::Numeric),
    );
}

#[test]
fn self_referential_tag_typedef_does_not_loop() {
    // `typedef struct SV SV` — the alias name equals the tag, so the alias
    // edge is `TypeName("SV") → Edge(TypeName("SV"))`. The shared visited set
    // must break the cycle and terminate at the `ClassName("SV")` leaf
    // (not spin / overflow).
    let src = "\
typedef struct SV SV;
void f(SV* p) { p->x; }
";
    let fa = fa(src);
    assert_eq!(
        fa.inferred_type_via_bag("p", Point { row: 1, column: 12 }),
        Some(InferredType::ClassName("SV".into())),
    );
}

#[test]
fn resolve_type_name_walks_alias_chain_to_leaf() {
    // The display-side leaf recovery chases a chosen spelling through the same
    // `TypeName` graph the flow type uses — `U16 → unsigned short`.
    let fa = fa("typedef unsigned short U16;\n");
    assert_eq!(
        fa.resolve_type_name("U16", None),
        Some(InferredType::ClassName("unsigned short".into())),
    );
}

#[test]
fn member_type_spelling_recovers_the_alias_edge() {
    // A field declared with an alias spelling records a `Variable →
    // Edge(TypeName(spelling))` witness; `member_type_spelling` recovers that
    // spelling — the macro/alias name hover walks for the concrete leaf.
    let fa = fa("typedef unsigned short U16;\nstruct S { U16 op_type; };\n");
    assert_eq!(fa.member_type_spelling("S", "op_type", None, crate::model::file_analysis::MemberKind::VALUE).as_deref(), Some("U16"));
}

#[test]
fn typedef_struct_receiver_member_type() {
    // A `typedef struct S_ { int field_f; } S;` receiver `S* p` resolves the
    // member `field_f` — the typedef case of the plain-struct member lookup.
    let src = "\
typedef struct S_ { int field_f; } S;
void g(S* p) { p->field_f; }
";
    let fa = fa(src);
    assert_eq!(
        fa.field_type_on_class("S", "field_f", None, crate::model::file_analysis::MemberKind::VALUE),
        Some(InferredType::Numeric),
    );
}

/// `c ? a : b` is one of its arms, and GNU's `a ?: b` is `a` or `b`.
#[test]
fn a_choice_gives_one_of_its_arms() {
    let fa = fa("struct B {};\nvoid f(bool c, B* p, B* q) { auto x = c ? p : q; auto y = p ?: q; int z; }\n");
    let at = Point { row: 1, column: 70 };
    let x = fa.inferred_type_via_bag("x", at);
    assert_eq!(x.as_ref().and_then(|t| t.class_name()), Some("B"));
    assert_eq!(fa.inferred_type_via_bag("y", at), x);
}
