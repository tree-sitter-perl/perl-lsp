//! What one residual run of a file hands the next (`stored::BagState`).

use super::*;

/// The entries name the bag they were solved on by address, and an edited
/// file's bag can be given its old one's. The edited file still answers
/// from its own equations.
#[test]
fn an_edited_file_at_its_old_address_answers_from_its_new_equations() {
    let build = |body: &str| {
        let src = format!("package Acme::Edit;\nsub pick {{ {body} }}\nsub outer {{ return pick() }}\n1;\n");
        let mut p = tree_sitter::Parser::new();
        p.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
        let tree = p.parse(&src, None).unwrap();
        crate::build::builder::build(&tree, src.as_bytes())
    };
    let row = |fa: &crate::model::file_analysis::FileAnalysis| {
        let att = WitnessAttachment::Member {
            owner: "Acme::Edit".into(),
            space: Default::default(),
            name: "pick".into(),
            aspect: super::super::MemberAspect::Returns,
        };
        let q = ReducerQuery::new(&att, None).with_receiver(Some(InferredType::ClassName("Acme::Edit".into())));
        let ladder = ClassLadder::of(&att).expect("a member has a ladder");
        ReducerRegistry::with_defaults().residual_row(fa, &q, &ladder)
    };
    let mut open = Box::new(build("return 1"));
    let was = row(&open);
    *open = build("return [1]");
    let now = row(&open);
    let fresh = std::thread::spawn(move || row(&build("return [1]"))).join().unwrap();
    assert_ne!(was, now, "the edit changed what `pick` returns");
    assert_eq!(now, fresh, "and the answer is what a first ask gets");
}
