//! What one residual run of a file hands the next (`stored::Kept`).

use super::*;

/// An edited file answers from its own equations, wherever its bag lies.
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

/// The runs of one memo scope hand each other what they solved, and the scope
/// takes it along when it closes.
#[test]
fn kept_answers_live_as_long_as_their_scope() {
    let mut p = tree_sitter::Parser::new();
    p.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let src = "package Acme::Keep;\nsub pick { return 1 }\n1;\n";
    let fa = crate::build::builder::build(&p.parse(src, None).unwrap(), src.as_bytes());
    let att = WitnessAttachment::Member { owner: "Acme::Keep".into(), space: Default::default(), name: "pick".into(), aspect: super::super::MemberAspect::Returns };
    let q = ReducerQuery::new(&att, None);
    let kept = || {
        let bag = fa.witnesses.id();
        with_scope_held(|kept: &mut stored::Kept| {
            let answers = kept.take(bag);
            let n = answers.len();
            kept.put(bag, answers);
            n
        })
    };
    {
        let _scope = FoldMemoScope::enter();
        ReducerRegistry::with_defaults().residual_row(&fa, &q, &ClassLadder::of(&att).unwrap());
        assert!(kept() > 0, "the next run in the scope starts from these");
    }
    let _scope = FoldMemoScope::enter();
    assert_eq!(kept(), 0);
}
